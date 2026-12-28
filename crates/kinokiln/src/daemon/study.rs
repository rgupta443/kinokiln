//! `video.study`: how an existing reel or video is made, so a new film can borrow its
//! structure. The daemon fetches a link with yt-dlp (if it is one), finds the cuts and how
//! much moves in each shot with ffmpeg, and has the words transcribed. What it means is for
//! the agent to say, looking at the frames.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use image::DynamicImage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::assemble::{Outcome, Stop};
use super::{ApiError, Control, Shared};
use crate::edit::captions::{self, Word};
use crate::edit::plan::SpeechSource;
use crate::library::Provenance;
use crate::models::{Asset, InputRef, Job, JobStatus, NewInput, NewJob};
use crate::video::{self, VideoInfo};

/// Longer videos are not reels: they take long to fetch and say little shot by shot.
const MAX_S: f64 = 20.0 * 60.0;
/// How different two frames must be (ffmpeg's scene score, 0-100) for a cut.
const CUT: f64 = 10.0;
/// Two cuts closer than this are one: a flash, or a transition's last frames.
const MIN_SHOT_S: f64 = 0.2;

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudiedShot {
    pub start_s: f64,
    pub end_s: f64,
    /// still, some or a lot: how much of the picture changes, by the camera or in front of it.
    pub movement: String,
}

// ---- asking for it ----------------------------------------------------------------------

fn is_link(video: &str) -> bool {
    video.contains("://")
}

/// A public web address, as yt-dlp may be given it.
fn check_link(link: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(link.trim()).map_err(|_| format!("{link:?} is not a link"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("the link must start with https://".into());
    }
    // Names only: nothing on this Mac or its network is a reel.
    match url.domain() {
        Some(d) if d.contains('.') && !d.ends_with(".local") => Ok(url.to_string()),
        _ => Err(format!("{link:?} is not a page on the web")),
    }
}

/// What is known of a video, or the jobs that are finding it out. Asking again is free.
pub fn study(shared: &Shared, video: &str) -> Result<Value, ApiError> {
    let video = video.trim();
    let (key, asset) = if is_link(video) {
        let link = check_link(video).map_err(bad)?;
        let had = shared.store.find_asset_by_link(&link)?;
        (link, had)
    } else {
        let id = shared
            .library
            .resolve(video)
            .map_err(|e| bad(format!("{e:#}")))?;
        let asset = shared.store.get_asset(&id)?;
        (id, asset)
    };
    if let Some(a) = &asset
        && a.meta.get("study").is_some()
    {
        return match shared.store.transcript_of(&a.id)? {
            Some((id, status, _)) if !status.is_terminal() => {
                Ok(json!({ "asset_id": a.id, "jobs": [id] }))
            }
            Some((_, JobStatus::Succeeded, t)) => Ok(view(a, t.as_ref())),
            _ => Ok(view(a, None)),
        };
    }
    let video = asset.map_or(key, |a| a.id);
    for status in [JobStatus::Queued, JobStatus::Loading, JobStatus::Running] {
        let jobs = shared.store.list_jobs(Some(status), None, 1000)?;
        if let Some(j) = jobs
            .iter()
            .find(|j| j.kind == "video.study" && j.params["video"] == video.as_str())
        {
            return Ok(json!({ "jobs": [j.id] }));
        }
    }
    let mut req = NewJob {
        kind: "video.study".into(),
        ..Default::default()
    };
    req.params.insert("video".into(), json!(video));
    let job = super::submit::submit(shared, req)?;
    Ok(json!({ "jobs": [job.id] }))
}

pub fn prepare(shared: &Shared, req: &NewJob, job: &mut Job) -> Result<(), ApiError> {
    let video = req
        .params
        .get("video")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("video.study needs params.video: a link or a video"))?;
    let video = if is_link(video) {
        if !video::tool("yt-dlp").is_absolute() {
            return Err(bad(
                "studying a link needs yt-dlp: install it with `brew install yt-dlp`, or save the \
                 video and give its file",
            ));
        }
        check_link(video).map_err(bad)?
    } else {
        let id = shared
            .library
            .resolve(video)
            .map_err(|e| bad(format!("{e:#}")))?;
        let asset = shared.store.get_asset(&id)?;
        if asset.is_none_or(|a| a.kind != "video") {
            return Err(bad(format!("{id} is not a video")));
        }
        job.inputs.push(InputRef {
            asset_id: id.clone(),
            role: "init".into(),
        });
        id
    };
    job.params = json!({ "task": "study", "video": video });
    Ok(())
}

// ---- doing it ---------------------------------------------------------------------------

pub async fn run(
    shared: &Arc<Shared>,
    job: &Job,
    ctl: &mut mpsc::UnboundedReceiver<Control>,
) -> Outcome {
    let _ = shared.store.set_status(&job.id, JobStatus::Running);
    let work = work(shared, job);
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return match done {
                Ok(()) => Outcome::Done,
                Err(e) => Outcome::Failed(format!("{e:#}")),
            },
            // Dropping the work stops the programs it started.
            msg = ctl.recv() => match msg {
                Some(Control::Cancel(id)) if id == job.id => return Outcome::Stopped(Stop::Cancelled),
                None | Some(Control::Shutdown) => return Outcome::Stopped(Stop::Shutdown),
                Some(_) => {}
            },
        }
    }
}

async fn work(shared: &Arc<Shared>, job: &Job) -> anyhow::Result<()> {
    let started = Instant::now();
    let stage = |p: f64, text: &str| {
        let _ = shared.store.set_progress(&job.id, p, Some(text));
        shared.emit_job(&job.id);
    };
    let video = job.params["video"].as_str().unwrap_or_default();
    let asset = if is_link(video) {
        stage(0.05, "fetching the video");
        fetch(shared, job, video).await?
    } else {
        shared
            .store
            .get_asset(video)?
            .context("the video is gone")?
    };
    let path = PathBuf::from(&asset.path);
    let info = {
        let path = path.clone();
        tokio::task::spawn_blocking(move || video::probe(&path)).await??
    };
    if info.duration_s > MAX_S {
        bail!("this video is longer than {} minutes", MAX_S / 60.0);
    }
    stage(0.5, "finding the cuts");
    let shots = shots(&measure(&path).await?, info.duration_s);
    let study = json!({ "shots": shots, "duration_s": info.duration_s, "sound": info.has_audio });
    shared.store.set_asset_meta(&asset.id, "study", &study)?;
    if info.has_audio && shared.store.transcript_of(&asset.id)?.is_none() {
        // The cuts are worth having without the words.
        if let Err(e) = super::submit::submit(
            shared,
            NewJob {
                kind: "audio.transcribe".into(),
                inputs: vec![NewInput {
                    asset: asset.id.clone(),
                    role: "init".into(),
                }],
                ..Default::default()
            },
        ) {
            tracing::warn!("study of {}: no transcript: {}", asset.id, e.1);
        }
    }
    if let Some(a) = shared.store.get_asset(&asset.id)? {
        shared.emit_asset(&a);
    }
    shared.store.finish_job(
        &job.id,
        JobStatus::Succeeded,
        None,
        Some(started.elapsed().as_secs_f64()),
        None,
    )?;
    shared.emit_job(&job.id);
    Ok(())
}

/// Download a link's video into the library.
async fn fetch(shared: &Shared, job: &Job, link: &str) -> anyhow::Result<Asset> {
    let dir = shared.paths.job_tmp(&job.id);
    std::fs::create_dir_all(&dir)?;
    let mut cmd = tokio::process::Command::new(video::tool("yt-dlp"));
    // The person's own yt-dlp settings could run commands or use their sign-ins.
    cmd.args([
        "--ignore-config",
        "--no-playlist",
        "--no-progress",
        "--no-warnings",
    ])
    .args(["--socket-timeout", "20", "--max-filesize", "1G"])
    .args(["--match-filters", &format!("!is_live & duration<=?{MAX_S}")])
    .args(["-S", "vcodec:h264,res:1080", "--merge-output-format", "mp4"])
    .arg("--write-info-json")
    .arg("--ffmpeg-location")
    .arg(video::tool("ffmpeg"))
    .arg("-o")
    .arg(dir.join("video.%(ext)s"))
    .args(["--", link])
    .stdin(Stdio::null())
    .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(600), cmd.output())
        .await
        .context("fetching the video took more than ten minutes")?
        .context("running yt-dlp")?;
    if !out.status.success() {
        let log = String::from_utf8_lossy(&out.stderr);
        let why = log
            .lines()
            .rev()
            .find(|l| l.contains("ERROR"))
            .unwrap_or("yt-dlp failed");
        bail!(
            "the video could not be fetched ({}). Private posts and ones that need a sign-in do \
             not work: save the video and give its file instead. If public links fail too, \
             `brew upgrade yt-dlp` may help",
            crate::util::truncate(why.trim_start_matches("ERROR: "), 300)
        );
    }
    let file = std::fs::read_dir(&dir)?
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            matches!(ext, "mp4" | "mov" | "webm" | "mkv")
        })
        .with_context(|| {
            format!(
                "there is no video to study there: it may be live, longer than {} minutes, or \
                 only pictures",
                MAX_S / 60.0
            )
        })?;
    let about: Value = std::fs::read(dir.join("video.info.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let by = ["channel", "uploader"]
        .iter()
        .find_map(|k| about[*k].as_str());
    let title = about["title"].as_str().map(str::to_string);
    let asset = shared.library.ingest(
        &file,
        false,
        Provenance {
            job_id: Some(job.id.clone()),
            origin: "imported".into(),
            // Someone else's work: to learn from, not to use.
            license: Some("its maker's: for study only".into()),
            engine_commercial_ok: false,
            title,
            tags: vec!["reference".into()],
            meta: json!({ "link": link, "by": by }),
            ..Default::default()
        },
    )?;
    shared.emit_asset(&asset);
    Ok(asset)
}

/// (time, how much the picture changed, scene score) of every frame.
async fn measure(path: &Path) -> anyhow::Result<Vec<(f64, f64, f64)>> {
    let out = tokio::process::Command::new(video::tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args([
            "-an",
            "-vf",
            "scale=320:-2,scdet=threshold=100,metadata=print:file=-",
        ])
        .args(["-f", "null", "-"])
        .kill_on_drop(true)
        .output()
        .await
        .context("running ffmpeg")?;
    if !out.status.success() {
        bail!(
            "ffmpeg could not read the video: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(parse_frames(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_frames(log: &str) -> Vec<(f64, f64, f64)> {
    let mut out: Vec<(f64, f64, f64)> = vec![];
    for line in log.lines() {
        let num = |s: &str| s.trim().parse::<f64>().unwrap_or(0.0);
        if let Some((_, t)) = line.split_once("pts_time:") {
            out.push((num(t), 0.0, 0.0));
        } else if let Some(last) = out.last_mut() {
            if let Some(v) = line.strip_prefix("lavfi.scd.mafd=") {
                last.1 = num(v);
            } else if let Some(v) = line.strip_prefix("lavfi.scd.score=") {
                last.2 = num(v);
            }
        }
    }
    out
}

fn shots(frames: &[(f64, f64, f64)], duration_s: f64) -> Vec<StudiedShot> {
    let first = frames.first().map_or(0.0, |f| f.0);
    let mut starts = vec![0.0];
    for (t, _, score) in frames {
        let t = t - first;
        if *score >= CUT && t - starts.last().unwrap() >= MIN_SHOT_S && duration_s - t >= MIN_SHOT_S
        {
            starts.push(t);
        }
    }
    let ends = starts.iter().skip(1).copied().chain([duration_s]);
    let round = |t: f64| (t * 100.0).round() / 100.0;
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| {
            // The middle of what changes from frame to frame, per second, without the cut.
            let mut change: Vec<f64> = frames
                .iter()
                .filter(|f| f.0 - first > start + 0.001 && f.0 - first < end - 0.001)
                .map(|f| f.1)
                .collect();
            change.sort_by(f64::total_cmp);
            let rate = change.len() as f64 / (end - start).max(0.01);
            let per_s = change.get(change.len() / 2).copied().unwrap_or(0.0) * rate;
            let movement = match per_s {
                x if x < 8.0 => "still",
                x if x < 60.0 => "some",
                _ => "a lot",
            };
            StudiedShot {
                start_s: round(start),
                end_s: round(end),
                movement: movement.into(),
            }
        })
        .collect()
}

// ---- what it says -----------------------------------------------------------------------

fn view(a: &Asset, transcript: Option<&Value>) -> Value {
    let study = &a.meta["study"];
    let shots: Vec<StudiedShot> =
        serde_json::from_value(study["shots"].clone()).unwrap_or_default();
    let total = study["duration_s"].as_f64().unwrap_or(0.0);
    let words: Vec<Word> = transcript
        .map(|t| {
            let whole = SpeechSource {
                asset: a.id.clone(),
                start_s: 0.0,
                in_s: 0.0,
                src_s: total,
                speed: 1.0,
                end_s: total,
            };
            captions::place_words(t, &whole)
        })
        .unwrap_or_default();
    let round = |t: f64| (t * 10.0).round() / 10.0;
    let lengths: Vec<f64> = shots.iter().map(|s| s.end_s - s.start_s).collect();
    let mean = |x: &[f64]| round(x.iter().sum::<f64>() / x.len().max(1) as f64);
    let last = shots.len().saturating_sub(1);
    let list: Vec<Value> = shots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let from = if i == 0 { -1.0 } else { s.start_s };
            let says: Vec<&str> = words
                .iter()
                .filter(|w| w.start >= from && (w.start < s.end_s || i == last))
                .map(|w| w.text.trim())
                .collect();
            let mut v = json!({ "shot": i + 1, "at_s": s.start_s,
                "seconds": round(s.end_s - s.start_s), "movement": s.movement });
            if !says.is_empty() {
                v["says"] = json!(says.join(" "));
            }
            v
        })
        .collect();
    let sound = match (study["sound"].as_bool(), words.is_empty(), transcript) {
        (Some(false), ..) => "none",
        (_, false, _) => "speech, perhaps with music",
        (_, true, Some(_)) => "no words: music or effects",
        _ => "not transcribed: is a transcription model installed?",
    };
    let mut out = json!({
        "asset_id": a.id,
        "path": a.path,
        "title": a.title,
        "link": a.meta.get("link"),
        "by": a.meta.get("by"),
        "duration_s": round(total),
        "width": a.width,
        "height": a.height,
        "pace": {
            "shots": shots.len(),
            "average_s": mean(&lengths),
            "shortest_s": round(lengths.iter().copied().fold(f64::INFINITY, f64::min)),
            "longest_s": round(lengths.iter().copied().fold(0.0, f64::max)),
            "cuts_in_first_3_s": shots.iter().skip(1).filter(|s| s.start_s <= 3.0).count(),
        },
        "sound": sound,
        "shots": list,
        "note": "Cuts are found by how much the picture changes: a dissolve can be missed and a \
                 flash taken for a cut. Look at the frames for what is shown, the text on screen \
                 and how the camera moves. Nobody has listened to the music.",
    });
    if let Some(first) = words.first() {
        out["speech"] = json!({
            "starts_s": round(first.start),
            "words": words.len(),
            "words_per_minute": (words.len() as f64 / (total / 60.0).max(0.01)).round(),
            "language": transcript.map(|t| t["language"].clone()),
        });
    }
    out
}

/// Pictures of every shot, for an agent that cannot watch: sheets with their captions.
/// Three frames a shot, or one when there are very many.
pub fn sheets(view: &Value) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    const MAX_SHEETS: usize = 5;
    let path = PathBuf::from(view["path"].as_str().unwrap_or_default());
    let info = video::probe(&path)?;
    let shots: Vec<(f64, f64)> = view["shots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["at_s"].as_f64()?, s["seconds"].as_f64()?)))
        .collect();
    let (cols, rows) = sheet_grid(&info);
    let per_shot = if shots.len() * 3 <= cols * rows * MAX_SHEETS {
        3
    } else {
        1
    };
    let per_sheet = cols * rows / per_shot;
    let mut out = vec![];
    for (n, part) in shots.chunks(per_sheet).take(MAX_SHEETS).enumerate() {
        let times: Vec<f64> = part
            .iter()
            .flat_map(|(at, len)| {
                let spots: &[f64] = if per_shot == 3 {
                    &[0.1, 0.5, 0.88]
                } else {
                    &[0.5]
                };
                spots.iter().map(move |x| at + len * x)
            })
            .collect();
        let frames = frames(&path, &info, &times)?;
        let cell = (1100 - (cols as u32 - 1) * 4) / cols as u32;
        let sheet = video::contact_sheet(&frames, cols as u32, cell)?;
        let mut jpeg = Vec::new();
        sheet.write_to(
            &mut std::io::Cursor::new(&mut jpeg),
            image::ImageFormat::Jpeg,
        )?;
        let first = n * per_sheet + 1;
        let how = if per_shot == 3 {
            "three frames each (start, middle, end)"
        } else {
            "one frame each"
        };
        out.push((
            format!(
                "Shots {first} to {}: {how}, {} to a row, left to right then down",
                first + part.len() - 1,
                cols / per_shot
            ),
            jpeg,
        ));
    }
    Ok(out)
}

/// Columns and rows of a sheet: both are read three frames at a time.
fn sheet_grid(info: &VideoInfo) -> (usize, usize) {
    if info.height > info.width {
        (6, 3)
    } else {
        (3, 6)
    }
}

/// Frames at `times`, a few at once.
fn frames(path: &Path, info: &VideoInfo, times: &[f64]) -> anyhow::Result<Vec<DynamicImage>> {
    let last = (info.duration_s - 0.1).max(0.0);
    let each = times.len().div_ceil(4).max(1);
    std::thread::scope(|s| {
        let parts: Vec<_> = times
            .chunks(each)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|t| video::frame_at(path, t.min(last)))
                        .collect::<anyhow::Result<Vec<_>>>()
                })
            })
            .collect();
        let mut out = vec![];
        for p in parts {
            out.extend(p.join().expect("grabbing frames")?);
        }
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_pages_are_fetched() {
        assert!(check_link("https://www.instagram.com/reels/abc/").is_ok());
        for no in [
            "file:///etc/passwd",
            "http://localhost/x",
            "http://127.0.0.1:7788/files/a",
            "http://[::1]/x",
            "http://printer.local/x",
            "--exec://x",
        ] {
            assert!(check_link(no).is_err(), "{no}");
        }
    }

    #[test]
    fn frames_become_shots() {
        let log = "frame:0 pts:0 pts_time:0\nlavfi.scd.mafd=0.000\nlavfi.scd.score=0.000\n\
                   frame:1 pts:1 pts_time:0.5\nlavfi.scd.mafd=40.1\nlavfi.scd.score=30.5\n";
        assert_eq!(parse_frames(log), [(0.0, 0.0, 0.0), (0.5, 40.1, 30.5)]);
        // Ten frames a second: still for 1 s, a cut, a flash right after it, then moving.
        let frames: Vec<_> = (0..30)
            .map(|i| match i {
                10 | 11 => (i as f64 / 10.0, 50.0, 40.0),
                i if i < 10 => (i as f64 / 10.0, 0.1, 0.0),
                _ => (i as f64 / 10.0, 9.0, 1.0),
            })
            .collect();
        let s = shots(&frames, 3.0);
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!((s[0].end_s, s[0].movement.as_str()), (1.0, "still"));
        assert_eq!((s[1].end_s, s[1].movement.as_str()), (3.0, "a lot"));
    }
}
