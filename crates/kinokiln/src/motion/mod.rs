//! Motion graphics: a scene is an HTML page that can draw any moment of a film
//! (`seek(ms)`), and this renders it to video by asking headless Chrome for each frame.
//!
//! Every frame is drawn on its own, so several pages share the work and the result is
//! the same on every run. Motion blur comes from averaging several captures spread
//! across each frame's shutter; a frame whose first and last captures are identical is
//! still, and the ones in between are not taken.

pub mod chrome;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc};

use chrome::{Browser, Page};

/// What every scene gets, run in the page before its own scripts: the helpers `K` (easing,
/// springs, word reveals, pointer paths, scenes) and the ready-made blocks `B` (titles,
/// charts, captions, frames, transitions).
pub const KIT: &str = concat!(include_str!("kit.js"), "\n", include_str!("blocks.js"));

/// The longest film one render will make; longer ones are rendered in parts.
pub const MAX_DURATION_S: f64 = 600.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Options {
    /// The page's size in CSS pixels: what the scene is laid out for.
    pub width: u32,
    pub height: u32,
    /// Device pixels per CSS pixel: 1 renders at the layout size, 2 at twice it.
    pub scale: f64,
    pub fps: f64,
    /// Captures averaged into each frame; 1 turns motion blur off.
    pub samples: u32,
    /// The part of each frame's interval the captures are spread across (0-1).
    pub shutter: f64,
    /// Where to start and stop in the film, in ms (default: all of it).
    pub from_ms: f64,
    pub to_ms: Option<f64>,
    /// Pages rendering at once.
    pub workers: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            scale: 1.0,
            fps: 30.0,
            samples: 6,
            shutter: 0.6,
            from_ms: 0.0,
            to_ms: None,
            workers: 4,
        }
    }
}

impl Options {
    /// The moments captured for frame `i`.
    fn sample_times(&self, i: u64) -> Vec<f64> {
        let dt = 1000.0 / self.fps;
        let t0 = self.from_ms + i as f64 * dt;
        (0..self.samples.max(1))
            .map(|j| t0 + j as f64 / self.samples.max(1) as f64 * self.shutter * dt)
            .collect()
    }

    /// The stretch to render and its frame count, for a scene `duration_ms` long.
    fn span(&self, duration_ms: f64) -> anyhow::Result<(f64, u64)> {
        let to = self.to_ms.unwrap_or(duration_ms).min(duration_ms);
        if !(duration_ms.is_finite() && duration_ms > 0.0) {
            bail!("the scene's duration must be a positive number of milliseconds");
        }
        if to <= self.from_ms {
            bail!(
                "nothing to render: from {:.2} s is not before the end at {:.2} s",
                self.from_ms / 1000.0,
                to / 1000.0
            );
        }
        if (to - self.from_ms) / 1000.0 > MAX_DURATION_S {
            bail!(
                "one render is at most {MAX_DURATION_S} s; render the film in parts (from_s, to_s)"
            );
        }
        Ok((
            to,
            (((to - self.from_ms) / 1000.0) * self.fps).round().max(1.0) as u64,
        ))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Rendered {
    pub frames: u64,
    /// Frames in which nothing moved.
    pub still_frames: u64,
    pub captures: u64,
    pub duration_s: f64,
    /// What the page complained about while it ran (missing files, console errors).
    pub notes: Vec<String>,
}

fn decode(b64: &str) -> anyhow::Result<Arc<Vec<u8>>> {
    Ok(Arc::new(
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .context("the browser returned a damaged picture")?,
    ))
}

/// The scene's length in ms: `window.duration`.
async fn duration_of(page: &Page) -> anyhow::Result<f64> {
    page.eval("window.duration")
        .await?
        .as_f64()
        .context("the scene must set window.duration (in ms); K.play(duration) does")
}

/// Render `scene` to an H.264 MP4 at `out`. `progress(done, total)` is called as frames
/// are written. Dropping the future stops the browser and the encoder.
pub async fn render(
    chrome: &Path,
    scene: &Path,
    out: &Path,
    opts: &Options,
    profile: &Path,
    progress: impl Fn(u64, u64),
) -> anyhow::Result<Rendered> {
    let browser = Browser::launch(chrome, profile, opts.width, opts.height).await?;
    let result = render_with(&browser, scene, out, opts, progress).await;
    let notes = browser.notes();
    browser.close().await;
    let mut done = result.map_err(|e| with_notes(e, &notes))?;
    done.notes = notes;
    Ok(done)
}

/// A failure, with what the page itself reported: usually the real cause.
fn with_notes(e: anyhow::Error, notes: &[String]) -> anyhow::Error {
    let text = format!("{e:#}");
    let extra: Vec<&String> = notes
        .iter()
        .filter(|n| !text.contains(n.as_str()))
        .collect();
    if extra.is_empty() {
        return e;
    }
    let list: Vec<&str> = extra.iter().map(|s| s.as_str()).collect();
    anyhow::anyhow!("{text}. The page reported: {}", list.join("; "))
}

async fn render_with(
    browser: &Arc<Browser>,
    scene: &Path,
    out: &Path,
    opts: &Options,
    progress: impl Fn(u64, u64),
) -> anyhow::Result<Rendered> {
    let size = (opts.width, opts.height);
    let first = Page::open(browser, scene, size, opts.scale, KIT).await?;
    let duration = duration_of(&first).await?;
    let (to, total) = opts.span(duration)?;
    let workers = opts.workers.clamp(1, 8).min(total as usize);
    let mut pages = vec![first];
    for _ in 1..workers {
        pages.push(Page::open(browser, scene, size, opts.scale, KIT).await?);
    }

    let n = opts.samples.max(1);
    let (fps, rate) = (opts.fps, opts.fps * n as f64);
    // Each run of `n` captures becomes one frame; odd sizes are trimmed for H.264.
    let blur = if n > 1 {
        format!("tmix=frames={n},select='not(mod(n+1\\,{n}))',setpts=N/{fps}/TB,")
    } else {
        String::new()
    };
    let filter = format!(
        "{blur}crop=trunc(iw/2)*2:trunc(ih/2)*2,scale=out_color_matrix=bt709:out_range=tv,format=yuv420p"
    );
    let mut ffmpeg = tokio::process::Command::new(crate::video::tool("ffmpeg"))
        .args(["-v", "error", "-y", "-f", "image2pipe", "-framerate"])
        .arg(format!("{rate}"))
        .args(["-c:v", "png", "-i", "-", "-vf", &filter, "-r"])
        .arg(format!("{fps}"))
        .args(["-c:v", "libx264", "-preset", "medium", "-crf", "14"])
        .args([
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
        ])
        .args(["-movflags", "+faststart"])
        .arg(out)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting ffmpeg (is it installed?)")?;
    let mut stdin = ffmpeg.stdin.take().expect("piped");
    let mut stderr = ffmpeg.stderr.take().expect("piped");
    let errors = tokio::spawn(async move {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s).await;
        s
    });

    // Frames are drawn out of order and written in order; a page may only run a few
    // frames ahead of the writer, so finished frames do not pile up in memory.
    let next = Arc::new(AtomicU64::new(0));
    let captures = Arc::new(AtomicU64::new(0));
    let ahead = Arc::new(Semaphore::new(workers * 4));
    let (tx, mut rx) = mpsc::channel::<(u64, Vec<Arc<Vec<u8>>>, bool)>(workers * 4);
    let mut tasks = tokio::task::JoinSet::new();
    for page in pages {
        let (next, captures, ahead, tx, opts) = (
            next.clone(),
            captures.clone(),
            ahead.clone(),
            tx.clone(),
            opts.clone(),
        );
        tasks.spawn(async move {
            loop {
                let permit = ahead.clone().acquire_owned().await?;
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= total {
                    return anyhow::Ok(());
                }
                // Given back by the writer, once this frame is on its way to the encoder.
                permit.forget();
                let times = opts.sample_times(i);
                let a = page.shot(times[0]).await?;
                let mut taken = 1;
                let (frames, still) = if times.len() == 1 {
                    (vec![decode(&a)?], false)
                } else {
                    let z = page.shot(times[times.len() - 1]).await?;
                    taken += 1;
                    if a == z {
                        (vec![decode(&a)?; times.len()], true)
                    } else {
                        let mut frames = vec![decode(&a)?];
                        for t in &times[1..times.len() - 1] {
                            frames.push(decode(&page.shot(*t).await?)?);
                            taken += 1;
                        }
                        frames.push(decode(&z)?);
                        (frames, false)
                    }
                };
                captures.fetch_add(taken, Ordering::Relaxed);
                if tx.send((i, frames, still)).await.is_err() {
                    return Ok(());
                }
            }
        });
    }
    drop(tx);

    let mut waiting: BTreeMap<u64, Vec<Arc<Vec<u8>>>> = BTreeMap::new();
    let (mut written, mut still_frames) = (0u64, 0u64);
    while written < total {
        tokio::select! {
            got = rx.recv() => {
                let Some((i, frames, still)) = got else { break };
                still_frames += still as u64;
                waiting.insert(i, frames);
                while let Some(frames) = waiting.remove(&written) {
                    for f in &frames {
                        if stdin.write_all(f).await.is_err() {
                            bail!("ffmpeg stopped: {}", errors.await.unwrap_or_default().trim());
                        }
                    }
                    written += 1;
                    ahead.add_permits(1);
                    progress(written, total);
                }
            }
            Some(ended) = tasks.join_next() => ended.context("a render page crashed")??,
        }
    }
    if written < total {
        // The pages stopped early: one of them failed.
        while let Some(ended) = tasks.join_next().await {
            ended.context("a render page crashed")??;
        }
        bail!("rendering stopped at frame {written} of {total}");
    }
    drop(stdin);
    let status = ffmpeg.wait().await?;
    if !status.success() {
        bail!("ffmpeg failed: {}", errors.await.unwrap_or_default().trim());
    }
    Ok(Rendered {
        frames: total,
        still_frames,
        captures: captures.load(Ordering::Relaxed),
        duration_s: (to - opts.from_ms) / 1000.0,
        notes: Vec::new(),
    })
}

/// The scene at each of `times_ms`, as PNGs, and what the page complained about. No
/// motion blur: these are for checking layout and timing while writing a scene.
pub async fn stills(
    chrome: &Path,
    scene: &Path,
    times_ms: &[f64],
    opts: &Options,
    profile: &Path,
) -> anyhow::Result<(Vec<Vec<u8>>, f64, Vec<String>)> {
    let browser = Browser::launch(chrome, profile, opts.width, opts.height).await?;
    let result = async {
        let page = Page::open(&browser, scene, (opts.width, opts.height), opts.scale, KIT).await?;
        let duration = duration_of(&page).await?;
        let mut out = Vec::new();
        for t in times_ms {
            let png = page.shot(t.clamp(0.0, (duration - 1.0).max(0.0))).await?;
            out.push(decode(&png)?.to_vec());
        }
        anyhow::Ok((out, duration))
    }
    .await;
    let notes = browser.notes();
    browser.close().await;
    let (pngs, duration) = result.map_err(|e| with_notes(e, &notes))?;
    Ok((pngs, duration, notes))
}

/// Stills as one JPEG sheet, left to right then top to bottom, sized for reading.
pub fn sheet(pngs: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
    let frames = pngs
        .iter()
        .map(|p| image::load_from_memory(p).context("decoding a still"))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let cols = sheet_columns(frames.len());
    let cell_w = (SHEET_W - (cols - 1) * 4) / cols;
    let sheet = crate::video::contact_sheet(&frames, cols, cell_w)?;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 86)
        .encode_image(&sheet)
        .context("encoding the sheet")?;
    Ok(jpeg)
}

/// As wide as a picture is worth sending: larger ones are scaled down before reading.
const SHEET_W: u32 = 1568;

fn sheet_columns(n: usize) -> u32 {
    match n {
        0 | 1 => 1,
        2..=4 => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_are_spread_across_the_shutter_and_never_reach_the_next_frame() {
        let o = Options {
            fps: 25.0,
            samples: 4,
            shutter: 0.5,
            from_ms: 1000.0,
            ..Options::default()
        };
        // 40 ms a frame, half of it open: captures 5 ms apart.
        assert_eq!(o.sample_times(0), vec![1000.0, 1005.0, 1010.0, 1015.0]);
        assert_eq!(o.sample_times(3), vec![1120.0, 1125.0, 1130.0, 1135.0]);
        let sharp = Options { samples: 1, ..o };
        assert_eq!(sharp.sample_times(2), vec![1080.0]);
    }

    #[test]
    fn the_span_follows_the_scene_and_the_part_asked_for() {
        let o = Options::default();
        assert_eq!(o.span(42_000.0).unwrap(), (42_000.0, 1260));
        let part = Options {
            from_ms: 8000.0,
            to_ms: Some(16_000.0),
            ..Options::default()
        };
        assert_eq!(part.span(42_000.0).unwrap(), (16_000.0, 240));
        // Past the end is the end.
        let over = Options {
            to_ms: Some(90_000.0),
            ..Options::default()
        };
        assert_eq!(over.span(42_000.0).unwrap(), (42_000.0, 1260));

        let backwards = Options {
            from_ms: 5000.0,
            to_ms: Some(4000.0),
            ..Options::default()
        };
        assert!(
            backwards
                .span(42_000.0)
                .unwrap_err()
                .to_string()
                .contains("nothing to render")
        );
        assert!(o.span(f64::NAN).is_err());
        assert!(
            o.span(700_000.0)
                .unwrap_err()
                .to_string()
                .contains("in parts")
        );
    }

    #[test]
    fn a_page_error_is_added_to_a_failure_once() {
        let notes = vec!["ReferenceError: cam is not defined (demo.js:42)".to_string()];
        let e = with_notes(anyhow::anyhow!("the scene never defined seek(ms)"), &notes);
        assert_eq!(
            e.to_string(),
            "the scene never defined seek(ms). The page reported: ReferenceError: cam is not defined (demo.js:42)"
        );
        let same = with_notes(anyhow::anyhow!("{}", notes[0]), &notes);
        assert_eq!(same.to_string(), notes[0]);
    }

    #[test]
    fn sheets_get_wider_cells_for_fewer_stills() {
        assert_eq!([1, 2, 4, 5, 9].map(sheet_columns), [1, 2, 2, 3, 3]);
    }
}
