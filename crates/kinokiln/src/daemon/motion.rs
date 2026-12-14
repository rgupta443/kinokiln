//! `video.motion` jobs: a scene page rendered to video by headless Chrome and ffmpeg
//! (see [`crate::motion`]); no model worker is involved. Checked when submitted, queued
//! like any job. Stills of a scene are taken at once, outside the queue.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::assemble::{Outcome, Stop};
use super::{ApiError, Control, Shared};
use crate::library::Provenance;
use crate::models::{Job, JobStatus, NewJob};
use crate::motion::{self, Options, chrome};

/// The most pixels a frame may have: 4K.
const MAX_PIXELS: f64 = 3840.0 * 2160.0;
/// The most stills in one sheet.
pub const MAX_STILLS: usize = 9;

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad(e.to_string())
}

/// The scene file a request names: an HTML page on this Mac.
fn scene_path(params: &Map<String, Value>) -> Result<PathBuf, ApiError> {
    let scene = params.get("scene").and_then(Value::as_str).ok_or_else(|| {
        bad("video.motion needs `scene`: the absolute path of the scene's HTML file")
    })?;
    let path = PathBuf::from(scene);
    if !path.is_absolute() {
        return Err(bad(format!(
            "scene must be an absolute path, not {scene:?}"
        )));
    }
    let is_html = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm"));
    if !is_html {
        return Err(bad(format!("scene must be an .html file, not {scene:?}")));
    }
    if !path.is_file() {
        return Err(bad(format!("scene {scene:?} does not exist")));
    }
    Ok(path)
}

/// Render settings from request parameters, checked.
fn options(params: &Map<String, Value>) -> Result<Options, ApiError> {
    let d = Options::default();
    let num = |k: &str| -> Result<Option<f64>, ApiError> {
        match params.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(Some)
                .ok_or_else(|| bad(format!("{k} must be a number"))),
        }
    };
    let draft = params
        .get("draft")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let width = num("width")?.unwrap_or(d.width as f64);
    let height = num("height")?.unwrap_or(d.height as f64);
    if !(160.0..=3840.0).contains(&width) || !(160.0..=3840.0).contains(&height) {
        return Err(bad("width and height must be between 160 and 3840"));
    }
    // A draft is for watching the timing: a quarter of the pixels and no motion blur.
    let scale = num("scale")?.unwrap_or(if draft { 0.5 } else { 1.0 });
    if !(0.25..=4.0).contains(&scale) {
        return Err(bad("scale must be between 0.25 and 4"));
    }
    if width * scale * height * scale > MAX_PIXELS {
        return Err(bad(format!(
            "{}x{} at scale {scale} is larger than 4K; lower the scale",
            width as u32, height as u32
        )));
    }
    let fps = num("fps")?.unwrap_or(d.fps);
    if !(1.0..=60.0).contains(&fps) {
        return Err(bad("fps must be between 1 and 60"));
    }
    let shutter = num("motion_blur")?.unwrap_or(if draft { 0.0 } else { d.shutter });
    if !(0.0..=1.0).contains(&shutter) {
        return Err(bad("motion_blur must be between 0 (off) and 1"));
    }
    let from_ms = num("from_s")?.unwrap_or(0.0) * 1000.0;
    let to_ms = num("to_s")?.map(|s| s * 1000.0);
    if from_ms < 0.0 || to_ms.is_some_and(|t| t <= from_ms) {
        return Err(bad("from_s must be 0 or more, and to_s after it"));
    }
    Ok(Options {
        width: width as u32,
        height: height as u32,
        scale,
        fps,
        samples: if shutter > 0.0 { d.samples } else { 1 },
        shutter,
        from_ms,
        to_ms,
        workers: d.workers,
    })
}

fn browser(shared: &Shared) -> Result<PathBuf, ApiError> {
    chrome::find(shared.cfg.chrome.as_deref()).ok_or_else(|| match &shared.cfg.chrome {
        Some(p) => bad(format!(
            "the browser set in config.toml (chrome = {p:?}) does not exist"
        )),
        None => bad(chrome::MISSING),
    })
}

/// Check a `video.motion` request and fill in the job.
pub fn prepare(shared: &Shared, req: &NewJob, job: &mut Job) -> Result<(), ApiError> {
    let scene = scene_path(&req.params)?;
    let opts = options(&req.params)?;
    browser(shared)?;
    job.params = json!({
        "task": "motion",
        "scene": scene,
        "options": opts,
        "title": req.params.get("title"),
        "width": (opts.width as f64 * opts.scale).round() as u32 / 2 * 2,
        "height": (opts.height as f64 * opts.scale).round() as u32 / 2 * 2,
        "fps": opts.fps,
    });
    Ok(())
}

/// Stills of a scene at `times_s`, as one JPEG sheet: for checking layout and timing
/// while writing it. Runs at once, beside whatever the queue is doing.
pub async fn stills(shared: &Shared, params: &Map<String, Value>) -> Result<Value, ApiError> {
    let scene = scene_path(params)?;
    let opts = options(params)?;
    let chrome = browser(shared)?;
    let times: Vec<f64> = params
        .get("times_s")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_f64)
                .filter(|t| t.is_finite())
                .collect()
        })
        .unwrap_or_default();
    if times.is_empty() || times.len() > MAX_STILLS {
        return Err(bad(format!("give 1 to {MAX_STILLS} times, in seconds")));
    }
    let ms: Vec<f64> = times.iter().map(|t| t.max(0.0) * 1000.0).collect();
    // The browser's throwaway profile: removed when it closes.
    let profile = shared
        .paths
        .tmp()
        .join(format!("stills-{}", ulid::Ulid::generate()));
    let (pngs, duration, notes) = motion::stills(&chrome, &scene, &ms, &opts, &profile)
        .await
        .map_err(|e| bad(format!("{e:#}")))?;
    let jpeg = tokio::task::spawn_blocking(move || motion::sheet(&pngs))
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!("sheet task: {e}")))??;
    let last = ((duration - 1.0) / 1000.0).max(0.0);
    Ok(json!({
        "scene": scene,
        "duration_s": duration / 1000.0,
        "times_s": times.iter().map(|t| t.clamp(0.0, last)).collect::<Vec<_>>(),
        "width": opts.width,
        "height": opts.height,
        "warnings": notes,
        "jpeg_base64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, jpeg),
    }))
}

pub async fn run(
    shared: &Arc<Shared>,
    job: &Job,
    ctl: &mut mpsc::UnboundedReceiver<Control>,
) -> Outcome {
    let started = Instant::now();
    let _ = shared.store.set_status(&job.id, JobStatus::Running);
    let work = render(shared, job, started);
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return match done {
                Ok(()) => Outcome::Done,
                Err(e) => Outcome::Failed(format!("{e:#}")),
            },
            // Leaving the render unfinished stops the browser and the encoder with it.
            msg = ctl.recv() => match msg {
                Some(Control::Cancel(id)) if id == job.id => return Outcome::Stopped(Stop::Cancelled),
                None | Some(Control::Shutdown) => return Outcome::Stopped(Stop::Shutdown),
                Some(_) => {}
            },
        }
    }
}

async fn render(shared: &Arc<Shared>, job: &Job, started: Instant) -> anyhow::Result<()> {
    let stage = |p: f64, text: &str| {
        let _ = shared.store.set_progress(&job.id, p, Some(text));
        shared.emit_job(&job.id);
    };
    let scene = PathBuf::from(job.params["scene"].as_str().unwrap_or_default());
    let opts: Options = serde_json::from_value(job.params["options"].clone())?;
    let chrome = browser(shared).map_err(|e| anyhow::anyhow!(e.1))?;
    let dir = shared.paths.job_tmp(&job.id);
    std::fs::create_dir_all(&dir)?;
    let out = dir.join("motion.mp4");

    stage(0.0, "opening the scene");
    let last_report = AtomicU64::new(0);
    let rendered = motion::render(
        &chrome,
        &scene,
        &out,
        &opts,
        &dir.join("chrome"),
        |done, total| {
            let now = started.elapsed().as_millis() as u64;
            if now.saturating_sub(last_report.load(Ordering::Relaxed)) >= 400 || done == total {
                last_report.store(now, Ordering::Relaxed);
                stage(
                    0.02 + 0.95 * done as f64 / total.max(1) as f64,
                    &format!("rendering frame {done} of {total}"),
                );
            }
        },
    )
    .await?;

    stage(0.98, "saving");
    let name = scene_name(&scene);
    let (w, h) = (
        job.params["width"].as_u64().unwrap_or(0),
        job.params["height"].as_u64().unwrap_or(0),
    );
    let mut meta = json!({
        "motion": {
            "scene": scene,
            "from_s": opts.from_ms / 1000.0,
            "frames": rendered.frames,
            "still_frames": rendered.still_frames,
            "motion_blur": opts.shutter,
            "render_s": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        },
    });
    if !rendered.notes.is_empty() {
        meta["warnings"] = json!(
            rendered
                .notes
                .iter()
                .map(|n| format!("the scene page reported: {n}"))
                .collect::<Vec<_>>()
        );
    }
    let asset = shared.library.ingest(
        &out,
        false,
        Provenance {
            job_id: Some(job.id.clone()),
            origin: "motion".into(),
            prompt: Some(format!(
                "Motion graphics from {name} ({:.1} s, {w}x{h})",
                rendered.duration_s
            )),
            engine_commercial_ok: true,
            title: job
                .params
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(Some(name)),
            tags: vec!["motion".into()],
            meta,
            params: Some(job.params.clone()),
            ..Default::default()
        },
    )?;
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

/// What to call a film made from this scene: its file's name, or its folder's when the
/// file is just `index.html` or `scene.html`.
fn scene_name(scene: &Path) -> String {
    let stem = scene
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("scene");
    match scene
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    {
        Some(dir) if matches!(stem, "index" | "scene" | "film" | "demo") => dir.to_string(),
        _ => stem.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn defaults_are_full_hd_at_30_fps_with_motion_blur() {
        let o = options(&Map::new()).unwrap();
        assert_eq!(o, Options::default());
        assert_eq!((o.width, o.height, o.fps, o.samples), (1920, 1080, 30.0, 6));
    }

    #[test]
    fn a_draft_is_small_and_sharp_unless_told_otherwise() {
        let o = options(&params(json!({ "draft": true }))).unwrap();
        assert_eq!((o.scale, o.samples, o.shutter), (0.5, 1, 0.0));
        let o = options(&params(
            json!({ "draft": true, "scale": 1, "motion_blur": 0.4 }),
        ))
        .unwrap();
        assert_eq!((o.scale, o.samples, o.shutter), (1.0, 6, 0.4));
    }

    #[test]
    fn a_part_of_the_film_is_given_in_seconds() {
        let o = options(&params(json!({ "from_s": 8, "to_s": 16.5 }))).unwrap();
        assert_eq!((o.from_ms, o.to_ms), (8000.0, Some(16500.0)));
        assert!(options(&params(json!({ "from_s": 8, "to_s": 8 }))).is_err());
        assert!(options(&params(json!({ "from_s": -1 }))).is_err());
    }

    #[test]
    fn sizes_rates_and_blur_out_of_range_are_refused() {
        for p in [
            json!({ "width": 100 }),
            json!({ "height": 5000 }),
            json!({ "width": 3840, "height": 2160, "scale": 2 }),
            json!({ "fps": 120 }),
            json!({ "motion_blur": 1.5 }),
            json!({ "scale": 0.1 }),
            json!({ "fps": "fast" }),
        ] {
            assert!(options(&params(p.clone())).is_err(), "{p}");
        }
        // 4K from a full-HD layout is fine.
        assert!(options(&params(json!({ "scale": 2 }))).is_ok());
    }

    #[test]
    fn the_scene_must_be_an_html_file_that_exists() {
        let dir = tempfile::tempdir().unwrap();
        let page = dir.path().join("demo.html");
        std::fs::write(&page, "<html></html>").unwrap();
        let ok = scene_path(&params(json!({ "scene": page }))).unwrap();
        assert_eq!(ok, page);

        let err = |v: Value| scene_path(&params(v)).unwrap_err().1;
        assert!(err(json!({})).contains("needs `scene`"));
        assert!(err(json!({ "scene": "demo.html" })).contains("absolute"));
        assert!(err(json!({ "scene": dir.path().join("demo.js") })).contains(".html"));
        assert!(err(json!({ "scene": dir.path().join("gone.html") })).contains("does not exist"));
    }

    #[test]
    fn a_film_is_named_after_its_scene_or_its_folder() {
        assert_eq!(scene_name(Path::new("/x/launch/teaser.html")), "teaser");
        assert_eq!(
            scene_name(Path::new("/x/product-demo/index.html")),
            "product-demo"
        );
        assert_eq!(
            scene_name(Path::new("/x/product-demo/demo.html")),
            "product-demo"
        );
    }
}
