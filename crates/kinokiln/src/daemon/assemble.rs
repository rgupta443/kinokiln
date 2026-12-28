//! `video.assemble` jobs: checked when submitted (so mistakes come back at once), queued
//! behind any transcriptions their captions need, then rendered in the daemon with
//! ffmpeg; no model worker is involved.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::mpsc;

use super::{ApiError, Control, Shared};
use crate::edit::captions::{self, Chunk, Word};
use crate::edit::ffmpeg::{self, Encoder};
use crate::edit::overlay;
use crate::edit::plan::{self, Plan, Role, SourceInfo, SpeechSource, Visual};
use crate::edit::text::Fonts;
use crate::edit::timeline::Timeline;
use crate::library::Provenance;
use crate::models::{InputRef, Job, JobStatus, NewInput, NewJob};

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad(e.to_string())
}

/// What the planner needs to know about every asset in the timeline.
fn sources(shared: &Shared, t: &Timeline) -> Result<HashMap<String, SourceInfo>, ApiError> {
    let ids = t
        .clips
        .iter()
        .filter_map(|c| c.asset.clone())
        .chain(t.audio.iter().map(|a| a.asset.clone()));
    let mut out = HashMap::new();
    for id in ids {
        if out.contains_key(&id) {
            continue;
        }
        let a = shared
            .store
            .get_asset(&id)?
            .ok_or_else(|| bad(format!("asset {id} not found")))?;
        // Music is whatever music_generate made; everything else defaults to voice.
        let music = match &a.job_id {
            Some(j) => shared
                .store
                .get_job(j)?
                .is_some_and(|j| j.kind == "audio.music"),
            None => false,
        };
        out.insert(
            id,
            SourceInfo {
                kind: a.kind.clone(),
                path: a.path.clone(),
                duration_s: a.duration_s,
                width: a.width,
                height: a.height,
                fps: a.meta.get("fps").and_then(Value::as_f64),
                has_audio: a.kind == "audio"
                    || a.meta
                        .get("has_audio")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                loudness_lufs: a.meta.get("loudness_lufs").and_then(Value::as_f64),
                music,
            },
        );
    }
    Ok(out)
}

fn caption_source(t: &Timeline, plan: &Plan) -> Result<Option<String>, String> {
    let Some(c) = &t.captions else {
        return Ok(None);
    };
    if c.lines.is_some() {
        return Ok(None);
    }
    let from = c
        .from
        .clone()
        .unwrap_or_else(|| plan.default_caption_source().to_string());
    if !matches!(from.as_str(), "voice" | "clips" | "all") {
        return Err(format!("captions.from {from:?} is not voice, clips or all"));
    }
    Ok(Some(from))
}

/// Validate and resolve a `video.assemble` request into `job` (inputs and params).
/// Transcriptions the captions need are queued first, so they run before the render.
pub fn prepare(shared: &Shared, req: &NewJob, job: &mut Job) -> Result<(), ApiError> {
    let (raw, project) = super::projects::timeline_for(shared, &req.params)?;
    let mut t: Timeline = serde_json::from_value(raw).map_err(|e| bad(format!("timeline: {e}")))?;
    let resolve = |a: &str| shared.library.resolve(a).map_err(|e| bad(format!("{e:#}")));
    for c in &mut t.clips {
        if let Some(a) = &c.asset {
            c.asset = Some(resolve(a)?);
        }
    }
    for a in &mut t.audio {
        a.asset = resolve(&a.asset)?;
    }
    let srcs = sources(shared, &t)?;
    let mut plan = plan::plan(&t, &srcs).map_err(bad)?;
    overlay::validate_texts(&t.texts, &plan).map_err(bad)?;
    plan.warnings.extend(speech_under_voice(shared, &plan)?);

    let mut transcribe_jobs = Vec::new();
    if let Some(c) = &t.captions {
        overlay::caption_look(c, &plan).map_err(bad)?;
        if let Some(lines) = &c.lines {
            for (i, l) in lines.iter().enumerate() {
                if l.end_s <= l.start_s || l.start_s < 0.0 || l.text.trim().is_empty() {
                    return Err(bad(format!(
                        "captions.lines {}: needs text and end_s after start_s",
                        i + 1
                    )));
                }
            }
        }
        if let Some(from) = caption_source(&t, &plan).map_err(bad)? {
            let speech = plan.speech_sources(&from);
            if speech.is_empty() {
                return Err(bad(format!(
                    "captions from {from}: there is no {} to caption; add a voice track, use \
                     clips with sound (captions.from = \"clips\"), or write captions.lines",
                    if from == "voice" {
                        "voice track"
                    } else {
                        "speech"
                    }
                )));
            }
            let assets: BTreeSet<String> = speech.into_iter().map(|s| s.asset).collect();
            for asset in assets {
                match shared.store.transcript_of(&asset)? {
                    Some((_, JobStatus::Succeeded, Some(_))) => {}
                    Some((id, status, _)) if !status.is_terminal() => transcribe_jobs.push(id),
                    _ => {
                        let tj = super::submit::submit(
                            shared,
                            NewJob {
                                kind: "audio.transcribe".into(),
                                inputs: vec![NewInput {
                                    asset: asset.clone(),
                                    role: "init".into(),
                                }],
                                priority: req.priority,
                                ..Default::default()
                            },
                        )
                        .map_err(|e| {
                            bad(format!(
                                "captions need a transcript of {asset}, but transcribing failed: {}",
                                e.1
                            ))
                        })?;
                        transcribe_jobs.push(tj.id);
                    }
                }
            }
        }
    }

    let mut inputs: Vec<InputRef> = Vec::new();
    let mut add = |asset_id: &str, role: &str| {
        if !inputs
            .iter()
            .any(|i| i.asset_id == asset_id && i.role == role)
        {
            inputs.push(InputRef {
                asset_id: asset_id.to_string(),
                role: role.to_string(),
            });
        }
    };
    for c in &plan.clips {
        if let Some(a) = &c.asset {
            add(a, "clip");
        }
    }
    for a in plan.audio.iter().filter(|a| a.role != Role::Clip) {
        add(&a.asset, a.role.as_str());
    }
    job.inputs = inputs;
    job.params = json!({
        "task": "assemble",
        "timeline": t,
        "title": req.params.get("title"),
        "transcribe_jobs": transcribe_jobs,
        "width": plan.width,
        "height": plan.height,
        "fps": plan.fps,
        "duration_s": (plan.total_s * 100.0).round() / 100.0,
        "warnings": plan.warnings,
    });
    // A draft: save the checked timeline as its newest version, rendered by this job.
    if let Some(p) = project {
        let id = p.id.clone();
        let title = req.params.get("title").and_then(Value::as_str);
        let (n, title) =
            super::projects::record(shared, p, job.params["timeline"].clone(), title, job)?;
        job.params["project"] = json!(id);
        job.params["project_version"] = json!(n);
        job.params["title"] = json!(title);
    }
    // Queue after the transcriptions it waits for.
    job.created_at = crate::util::now();
    Ok(())
}

/// Why a render stopped early.
pub enum Stop {
    Cancelled,
    Shutdown,
}

pub enum Outcome {
    Done,
    Stopped(Stop),
    Failed(String),
}

struct Ctx<'a> {
    shared: &'a Arc<Shared>,
    job_id: &'a str,
    ctl: &'a mut mpsc::UnboundedReceiver<Control>,
}

impl Ctx<'_> {
    fn stage(&self, p: f64, stage: &str) {
        let _ = self.shared.store.set_progress(self.job_id, p, Some(stage));
        self.shared.emit_job(self.job_id);
    }
}

enum RunErr {
    Stop(Stop),
    Fail(String),
}

impl<E: std::fmt::Display> From<E> for RunErr {
    fn from(e: E) -> Self {
        RunErr::Fail(e.to_string())
    }
}

pub async fn run(
    shared: &Arc<Shared>,
    job: &Job,
    ctl: &mut mpsc::UnboundedReceiver<Control>,
) -> Outcome {
    let started = Instant::now();
    let _ = shared.store.set_status(&job.id, JobStatus::Running);
    let mut ctx = Ctx {
        shared,
        job_id: &job.id,
        ctl,
    };
    match render(&mut ctx, job, started).await {
        Ok(()) => Outcome::Done,
        Err(RunErr::Stop(s)) => Outcome::Stopped(s),
        Err(RunErr::Fail(m)) => Outcome::Failed(m),
    }
}

async fn render(ctx: &mut Ctx<'_>, job: &Job, started: Instant) -> Result<(), RunErr> {
    let shared = ctx.shared;
    ctx.stage(0.0, "planning");
    let t: Timeline = serde_json::from_value(job.params["timeline"].clone())?;
    let mut srcs = sources(shared, &t).map_err(|e| e.1)?;
    // Levelling needs every sound's loudness; older assets and video clips lack it.
    for s in srcs.values_mut() {
        if s.has_audio && s.loudness_lufs.is_none() {
            let path = PathBuf::from(&s.path);
            s.loudness_lufs = tokio::task::spawn_blocking(move || crate::audio::loudness(&path))
                .await
                .ok()
                .flatten()
                .map(|(lufs, _)| lufs);
        }
    }
    let mut plan = plan::plan(&t, &srcs)?;
    plan.warnings
        .extend(speech_under_voice(shared, &plan).map_err(|e| e.1)?);

    // Captions: written lines, or words from the transcripts.
    let look = match &t.captions {
        Some(c) => Some(overlay::caption_look(c, &plan)?),
        None => None,
    };
    let mut chunks: Vec<Chunk> = Vec::new();
    if let (Some(c), Some(look)) = (&t.captions, &look) {
        if let Some(lines) = &c.lines {
            chunks = lines
                .iter()
                .map(|l| Chunk {
                    words: vec![Word {
                        text: l.text.clone(),
                        start: l.start_s,
                        end: l.end_s,
                    }],
                    start: l.start_s,
                    end: l.end_s.min(plan.total_s),
                    timed: false,
                })
                .collect();
        } else if let Some(from) = caption_source(&t, &plan)? {
            let mut words = Vec::new();
            for src in plan.speech_sources(&from) {
                match shared.store.transcript_of(&src.asset)? {
                    Some((_, JobStatus::Succeeded, Some(tr))) => {
                        words.extend(captions::place_words(&tr, &src))
                    }
                    Some((id, status, _)) => {
                        let err = shared
                            .store
                            .get_job(&id)?
                            .and_then(|j| j.error)
                            .unwrap_or_default();
                        return Err(RunErr::Fail(format!(
                            "the captions need a transcript of {}, but its transcription {id} is \
                             {}{}",
                            src.asset,
                            status.as_str(),
                            if err.is_empty() {
                                String::new()
                            } else {
                                format!(": {err}")
                            }
                        )));
                    }
                    None => {
                        return Err(RunErr::Fail(format!(
                            "no transcript of {} for the captions",
                            src.asset
                        )));
                    }
                }
            }
            if let Some(f) = &c.fix {
                words = captions::apply_fixes(words, f);
            }
            chunks = captions::chunk(words, look.max_words, look.strip_punct);
        }
    }
    plan.warnings.extend(captions_in_fades(&plan, &chunks));

    let dir = shared.paths.job_tmp(&job.id);
    std::fs::create_dir_all(&dir)?;

    // The text layer, drawn on all cores off the async runtime.
    let mut text_list: Option<PathBuf> = None;
    if !chunks.is_empty() || !t.texts.is_empty() {
        ctx.stage(0.02, "drawing captions and text");
        let font = shared.cfg.font.clone();
        let (plan2, texts, chunks2, dir2) =
            (plan.clone(), t.texts.clone(), chunks.clone(), dir.clone());
        let caps = t.captions.clone();
        let list = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<PathBuf>> {
            let fonts = Fonts::load(font.as_deref().map(Path::new))?;
            let look = match &caps {
                Some(c) => Some(overlay::caption_look(c, &plan2).map_err(anyhow::Error::msg)?),
                None => None,
            };
            let ov = overlay::build(&plan2, &fonts, &chunks2, look.as_ref(), &texts)
                .map_err(anyhow::Error::msg)?;
            if ov.is_empty() {
                return Ok(None);
            }
            Ok(Some(
                ov.write(&dir2.join("text"), plan2.fps, plan2.total_s)?.0,
            ))
        })
        .await
        .map_err(|e| RunErr::Fail(format!("drawing text: {e}")))?
        .map_err(|e| RunErr::Fail(format!("drawing text: {e:#}")))?;
        text_list = list;
    }

    // Pass 1: sound.
    ctx.stage(0.05, "mixing sound");
    let mix = dir.join("mix.wav");
    run_ffmpeg(ctx, &ffmpeg::audio_mix_args(&plan, &mix), None).await?;
    let measured = crate::audio::loudness(&mix);
    let gain = match measured {
        Some((lufs, _)) => (plan.loudness_lufs - lufs).clamp(-30.0, 20.0),
        None => 0.0,
    };

    // Pass 2: picture, text and the levelled sound.
    let out = dir.join("assembled.mp4");
    let mut encoder = Encoder::VideoToolbox;
    let progress = Some((0.1, 0.97, plan.total_s));
    let args = ffmpeg::video_args(&plan, &mix, text_list.as_deref(), gain, &out, encoder);
    ctx.stage(0.1, "rendering");
    if let Err(e) = run_ffmpeg(ctx, &args, progress).await {
        match e {
            RunErr::Fail(msg) => {
                tracing::warn!(job = %job.id, "hardware encoding failed, using libx264: {msg}");
                encoder = Encoder::X264;
                let args =
                    ffmpeg::video_args(&plan, &mix, text_list.as_deref(), gain, &out, encoder);
                ctx.stage(0.1, "rendering (software encoder)");
                run_ffmpeg(ctx, &args, progress).await?;
            }
            stop => return Err(stop),
        }
    }

    ctx.stage(0.98, "saving");
    let final_level = crate::audio::loudness(&out);
    let mut licenses = BTreeSet::new();
    let mut conditions = BTreeSet::new();
    for i in &job.inputs {
        if let Some(a) = shared.store.get_asset(&i.asset_id)? {
            if let Some(l) = a.license {
                licenses.insert(l);
            }
            if let Some(c) = a.meta.get("license_conditions").and_then(Value::as_str) {
                conditions.insert(c.to_string());
            }
        }
    }
    let r2 = |x: f64| (x * 10.0).round() / 10.0;
    let mut meta = json!({
        "timeline": plan.summary(),
        "encoder": match encoder { Encoder::VideoToolbox => "h264_videotoolbox", Encoder::X264 => "libx264" },
    });
    if let Some((lufs, peak)) = final_level {
        meta["loudness_lufs"] = json!(r2(lufs));
        meta["true_peak_db"] = json!(r2(peak));
    }
    if !chunks.is_empty() {
        let preview: Vec<String> = chunks.iter().take(12).map(Chunk::text).collect();
        meta["captions"] = json!({
            "count": chunks.len(),
            "first": preview,
        });
    }
    if !plan.warnings.is_empty() {
        meta["warnings"] = json!(plan.warnings);
    }
    if !conditions.is_empty() {
        meta["license_conditions"] = json!(conditions.into_iter().collect::<Vec<_>>().join(" "));
    }
    let title = job
        .params
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string);
    let project = job
        .params
        .get("project")
        .and_then(Value::as_str)
        .map(str::to_string);
    let asset = shared.library.ingest(
        &out,
        false,
        Provenance {
            job_id: Some(job.id.clone()),
            origin: "assembled".into(),
            prompt: Some(describe(&plan, &t, chunks.len())),
            seed: None,
            engine: None,
            license: (!licenses.is_empty())
                .then(|| licenses.into_iter().collect::<Vec<_>>().join(" + ")),
            engine_commercial_ok: true,
            parents: job.inputs.clone(),
            title,
            tags: project.iter().map(|p| format!("project:{p}")).collect(),
            project: project.clone(),
            meta,
            params: Some(job.params.clone()),
            ..Default::default()
        },
    )?;
    if let (Some(p), Some(session)) = (&project, job.request["session"].as_str()) {
        shared.store.claim_pieces(p, &asset.id, session)?;
    }
    shared.emit_asset(&asset);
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

/// Clips whose own speech (known from an earlier transcript) plays while a voice-over
/// talks: even muted, the person's lips move under someone else's words.
fn speech_under_voice(shared: &Shared, plan: &Plan) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::new();
    if plan.voice_spans.is_empty() {
        return Ok(out);
    }
    for (i, c) in plan.clips.iter().enumerate() {
        let (Some(asset), Visual::Video { .. }) = (&c.asset, &c.visual) else {
            continue;
        };
        let Some((_, JobStatus::Succeeded, Some(tr))) = shared.store.transcript_of(asset)? else {
            continue;
        };
        let src = SpeechSource {
            asset: asset.clone(),
            start_s: c.start_s,
            in_s: c.in_s,
            src_s: c.src_s,
            speed: c.speed,
            end_s: c.start_s + c.dur_s,
        };
        let clash: Vec<Word> = captions::place_words(&tr, &src)
            .into_iter()
            .filter(|w| {
                plan.voice_spans
                    .iter()
                    .any(|(a, b)| w.start < *b && w.end > *a)
            })
            .collect();
        if let (Some(first), Some(last)) = (clash.first(), clash.last()) {
            out.push(format!(
                "clip {} ({asset}): someone speaks in it at {:.1}-{:.1} s (\"{}\") while the \
                 voice-over plays; even muted, their lips move. Trim the clip or use another shot.",
                i + 1,
                first.start,
                last.end,
                clash
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
    }
    Ok(out)
}

/// Captions left on screen while the picture fades through black or out at the end.
fn captions_in_fades(plan: &Plan, chunks: &[Chunk]) -> Vec<String> {
    let mut dark: Vec<(f64, f64)> = plan
        .clips
        .iter()
        .filter_map(|c| match &c.transition {
            Some((t, d)) if t == "fadeblack" || t == "fadewhite" => {
                Some((c.start_s + d * 0.3, c.start_s + d * 0.7))
            }
            _ => None,
        })
        .collect();
    if plan.fade_out_s > 0.0 {
        dark.push((plan.total_s - plan.fade_out_s * 0.5, plan.total_s));
    }
    chunks
        .iter()
        .filter_map(|c| {
            let (a, b) = dark.iter().find(|(a, b)| c.start < *b && c.end > *a)?;
            Some(format!(
                "caption \"{}\" is still on screen at {:.1}-{:.1} s while the picture fades; \
                 start the fade later or end the voice-over sooner",
                c.text(),
                a.max(c.start),
                b.min(c.end)
            ))
        })
        .collect()
}

/// One line saying what the video is made of, used as its searchable prompt.
fn describe(plan: &Plan, t: &Timeline, captions: usize) -> String {
    let mut parts = vec![format!(
        "{} clip{}",
        plan.clips.len(),
        if plan.clips.len() == 1 { "" } else { "s" }
    )];
    for (role, name) in [
        (Role::Voice, "voice-over"),
        (Role::Music, "music"),
        (Role::Sfx, "sound effects"),
    ] {
        if plan.audio.iter().any(|a| a.role == role) {
            parts.push(name.into());
        }
    }
    if captions > 0 {
        parts.push("captions".into());
    }
    if !t.texts.is_empty() {
        parts.push(format!(
            "text: {}",
            t.texts
                .iter()
                .map(|x| x.text.replace('\n', " "))
                .collect::<Vec<_>>()
                .join(" / ")
        ));
    }
    format!(
        "Edit of {} ({:.1} s, {}x{})",
        parts.join(", "),
        plan.total_s,
        plan.width,
        plan.height
    )
}

/// Run ffmpeg, reporting progress (`(from, to, total_s)` maps its output time onto the
/// job's progress) and killing it when the job is cancelled or the daemon stops.
async fn run_ffmpeg(
    ctx: &mut Ctx<'_>,
    args: &[String],
    progress: Option<(f64, f64, f64)>,
) -> Result<(), RunErr> {
    let mut child = tokio::process::Command::new(crate::video::tool("ffmpeg"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| RunErr::Fail(format!("starting ffmpeg (is it installed?): {e}")))?;
    let mut stderr = child.stderr.take().expect("piped");
    let err_task = tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        s
    });
    let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
    let mut last = Instant::now();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    if let (Some((from, to, total)), Some(us)) =
                        (progress, l.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()))
                        && last.elapsed().as_millis() > 400 && total > 0.0 {
                            last = Instant::now();
                            let f = (us / 1e6 / total).clamp(0.0, 1.0);
                            ctx.stage(from + (to - from) * f, "rendering");
                        }
                }
                _ => break,
            },
            msg = ctx.ctl.recv() => {
                let stop = match msg {
                    Some(Control::Cancel(id)) if id == ctx.job_id => Some(Stop::Cancelled),
                    None | Some(Control::Shutdown) => Some(Stop::Shutdown),
                    Some(_) => None,
                };
                if let Some(stop) = stop {
                    let _ = child.kill().await;
                    return Err(RunErr::Stop(stop));
                }
            }
        }
    }
    let status = child.wait().await?;
    let err = err_task.await.unwrap_or_default();
    if !status.success() {
        let tail: Vec<&str> = err.lines().rev().take(12).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        return Err(RunErr::Fail(format!("ffmpeg failed: {}", tail.join("\n"))));
    }
    Ok(())
}
