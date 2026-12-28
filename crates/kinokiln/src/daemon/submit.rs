//! Turning a request into a queued job: resolve inputs, pick and check the engine, merge
//! defaults and presets, fix the seed. The stored `params` are enough to reproduce a result.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::{ApiError, Shared, characters, projects};
use crate::engines::EngineSpec;
use crate::library::Provenance;
use crate::media;
use crate::models::{InputRef, Job, JobStatus, NewJob};
use crate::util::{new_job_id, now};

/// ~1 megapixel sizes, multiples of 64, for common aspect ratios.
pub const ASPECTS: &[(&str, u32, u32)] = &[
    ("1:1", 1024, 1024),
    ("16:9", 1344, 768),
    ("9:16", 768, 1344),
    ("4:3", 1152, 896),
    ("3:4", 896, 1152),
    ("3:2", 1216, 832),
    ("2:3", 832, 1216),
    ("4:5", 896, 1120),
    ("5:4", 1120, 896),
    ("21:9", 1536, 640),
];

/// Transform ops done natively in the daemon, without a model.
const LIGHT_OPS: &[&str] = &["crop", "resize"];

enum Plan {
    /// Runs on a model worker via the queue.
    Engine { task: String },
    /// Runs in-process immediately.
    Light { op: String },
    /// Downloads an engine's weights on its worker.
    Pull,
    /// Rendered by the daemon itself (ffmpeg), queued like any job.
    Assemble,
    /// A scene page rendered by the daemon with headless Chrome, queued like any job.
    Motion,
    /// A video fetched and measured by the daemon, queued like any job.
    Study,
}

/// Queue a job. One made for a project that does not exist yet starts it, as a draft that
/// collects its pieces until the first edit.
pub fn submit(shared: &Shared, mut req: NewJob) -> Result<Job, ApiError> {
    let name = req.project.take().filter(|p| !p.trim().is_empty());
    let Some(name) = name else {
        return queue(shared, req);
    };
    if req.kind == "video.assemble" {
        return Err(ApiError::bad(
            "video.assemble takes its project in params.project",
        ));
    }
    let (project, is_new) = projects::find_or_new(shared, name.trim())?;
    req.project = Some(project.id.clone());
    projects::may_make(shared, &project, &req)?;
    let job = queue(shared, req)?;
    if is_new {
        shared.store.put_project(&project)?;
        shared.emit_job(&job.id);
    }
    Ok(job)
}

fn queue(shared: &Shared, req: NewJob) -> Result<Job, ApiError> {
    let plan = match req.kind.as_str() {
        "image.generate" => Plan::Engine { task: "t2i".into() },
        "video.generate" => Plan::Engine {
            task: if req.inputs.iter().any(|i| i.role == "init") {
                "i2v".into()
            } else {
                "t2v".into()
            },
        },
        "image.edit" => Plan::Engine {
            task: "edit".into(),
        },
        "image.transform" => {
            let op = req
                .params
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::bad("image.transform needs params.op"))?
                .to_string();
            if LIGHT_OPS.contains(&op.as_str()) {
                Plan::Light { op }
            } else {
                Plan::Engine { task: op }
            }
        }
        "audio.speech" => Plan::Engine { task: "tts".into() },
        "audio.music" => Plan::Engine {
            task: "music".into(),
        },
        "audio.transcribe" => Plan::Engine {
            task: "transcribe".into(),
        },
        "video.lipsync" => Plan::Engine {
            task: "lipsync".into(),
        },
        "engine.pull" => Plan::Pull,
        "video.assemble" => Plan::Assemble,
        "video.motion" => Plan::Motion,
        "video.study" => Plan::Study,
        other => return Err(ApiError::bad(format!("unknown job kind {other:?}"))),
    };
    if !req.characters.is_empty() && !matches!(plan, Plan::Engine { .. }) {
        return Err(ApiError::bad(
            "characters apply to image generation, editing and speech only",
        ));
    }
    if matches!(plan, Plan::Assemble) && !req.inputs.is_empty() {
        return Err(ApiError::bad(
            "video.assemble takes its assets in params.timeline, not inputs",
        ));
    }
    if matches!(plan, Plan::Motion) && !req.inputs.is_empty() {
        return Err(ApiError::bad(
            "video.motion takes a scene file in params.scene, not inputs",
        ));
    }

    let mut inputs = Vec::new();
    for i in &req.inputs {
        let asset_id = shared
            .library
            .resolve(&i.asset)
            .map_err(|e| ApiError::bad(format!("{e:#}")))?;
        inputs.push(InputRef {
            asset_id,
            role: i.role.clone(),
        });
    }
    let has_init = inputs.iter().any(|i| i.role == "init");
    if matches!(req.kind.as_str(), "image.edit" | "image.transform") && !has_init {
        return Err(ApiError::bad(format!("{} needs an input image", req.kind)));
    }
    if req.kind == "audio.transcribe" && !has_init {
        return Err(ApiError::bad(
            "audio.transcribe needs an audio or video file",
        ));
    }
    if req.kind == "video.lipsync" && !(has_init && inputs.iter().any(|i| i.role == "soundtrack")) {
        return Err(ApiError::bad(
            "video.lipsync needs a video (init) and the audio to say (soundtrack)",
        ));
    }
    check_input_kinds(shared, &req.kind, &inputs)?;

    let request = serde_json::to_value(&req).unwrap_or(Value::Null);
    let mut job = Job {
        id: new_job_id(),
        kind: req.kind.clone(),
        engine: None,
        status: JobStatus::Queued,
        priority: req.priority,
        request,
        params: Value::Null,
        inputs,
        progress: 0.0,
        stage: None,
        error: None,
        created_at: now(),
        started_at: None,
        finished_at: None,
        load_s: None,
        run_s: None,
        peak_memory_gb: None,
        result: None,
        assets: vec![],
    };

    match plan {
        Plan::Engine { task } => {
            if !req.characters.is_empty() && matches!(task.as_str(), "t2v" | "i2v") {
                return Err(ApiError::bad(
                    "video does not take characters directly: make a still of the character with \
                     image_generate (characters: [...]) and pass it as the video's start image",
                ));
            }
            if !req.characters.is_empty()
                && matches!(
                    task.as_str(),
                    "music" | "transcribe" | "upscale" | "remove_background" | "lipsync"
                )
            {
                return Err(ApiError::bad(format!(
                    "{} does not take characters",
                    req.kind
                )));
            }
            let chars = characters::load(shared, &req.characters)?;
            let wants_refs = job.inputs.iter().any(|i| i.role == "reference");
            // A clip made to a soundtrack (lip-sync takes its audio the same way, but needs
            // no engine feature for it).
            let soundtrack = job
                .inputs
                .iter()
                .find(|i| i.role == "soundtrack" && task != "lipsync")
                .cloned();
            let feature = if soundtrack.is_some() {
                Some("soundtrack")
            } else if wants_refs {
                Some("reference_image")
            } else {
                characters::needed_feature(&chars, &task)
            };
            let spec = pick_engine(shared, req.engine.as_deref(), Some(&task), feature, true)?;
            if soundtrack.is_some() && !spec.has_feature("soundtrack") {
                return Err(ApiError::bad(format!(
                    "engine {} cannot make a clip to a soundtrack; pick one whose features include soundtrack",
                    spec.id
                )));
            }
            if wants_refs && !spec.has_feature("reference_image") {
                return Err(ApiError::bad(format!(
                    "engine {} does not take reference images; pick one whose features include reference_image",
                    spec.id
                )));
            }
            let mut params = req.params.clone();
            if let Some(s) = &soundtrack {
                let asset = shared.store.get_asset(&s.asset_id)?;
                let len = asset.as_ref().and_then(|a| a.duration_s).ok_or_else(|| {
                    ApiError::bad(format!("soundtrack {} has no known length", s.asset_id))
                })?;
                params.insert("_soundtrack_s".into(), json!(len));
                // Where the speech pauses, so a clip that cannot hold all of it ends between
                // words rather than in one.
                if let Some(a) = asset {
                    let pauses = crate::audio::pauses(std::path::Path::new(&a.path), -35.0, 0.12);
                    params.insert("_soundtrack_pauses".into(), json!(pauses));
                }
            }
            if task == "lipsync" {
                lipsync_inputs(shared, &job.inputs, &mut params)?;
            }
            characters::apply(spec, &task, &chars, &mut job.inputs, &mut params)?;
            if let Some(max) = spec.limit_u32("max_input_images") {
                let n = job
                    .inputs
                    .iter()
                    .filter(|i| i.role == "init" || i.role == "reference")
                    .count();
                if n > max as usize {
                    return Err(ApiError::bad(format!(
                        "{} takes at most {max} input images per job (edited image plus references); got {n}",
                        spec.id
                    )));
                }
            }
            let init_dims = match job.inputs.iter().find(|i| i.role == "init") {
                Some(i) => shared
                    .store
                    .get_asset(&i.asset_id)?
                    .and_then(|a| Some((a.width?, a.height?))),
                None => None,
            };
            let voice_sample = job.inputs.iter().any(|i| i.role == "voice");
            job.params = resolve_params(shared, spec, &task, &params, init_dims, voice_sample)?;
            job.engine = Some(spec.id.clone());
            shared.store.insert_job(&job)?;
            shared.wake();
            shared.emit_job(&job.id);
        }
        Plan::Pull => {
            let id = req
                .engine
                .as_deref()
                .ok_or_else(|| ApiError::bad("engine.pull needs an engine id"))?;
            let spec = pick_engine(shared, Some(id), None, None, false)?;
            if shared.registry.is_installed(spec, &shared.paths) {
                return Err(ApiError::conflict(format!(
                    "engine {id} is already installed"
                )));
            }
            job.params = json!({ "task": "pull", "download_gb": spec.download_gb() });
            job.engine = Some(spec.id.clone());
            shared.store.insert_job(&job)?;
            shared.wake();
            shared.emit_job(&job.id);
        }
        Plan::Assemble => {
            super::assemble::prepare(shared, &req, &mut job)?;
            shared.store.insert_job(&job)?;
            shared.wake();
            shared.emit_job(&job.id);
        }
        Plan::Motion => {
            super::motion::prepare(shared, &req, &mut job)?;
            shared.store.insert_job(&job)?;
            shared.wake();
            shared.emit_job(&job.id);
        }
        Plan::Study => {
            super::study::prepare(shared, &req, &mut job)?;
            shared.store.insert_job(&job)?;
            shared.wake();
            shared.emit_job(&job.id);
        }
        Plan::Light { op } => {
            let mut params = req.params.clone();
            params.insert("task".into(), json!(op));
            job.params = Value::Object(params);
            job.status = JobStatus::Running;
            job.started_at = Some(now());
            shared.store.insert_job(&job)?;
            let result = run_light(shared, &job, &op);
            match result {
                Ok(()) => {
                    shared
                        .store
                        .finish_job(&job.id, JobStatus::Succeeded, None, None, None)?
                }
                Err(e) => {
                    shared.store.finish_job(
                        &job.id,
                        JobStatus::Failed,
                        Some(&format!("{e:#}")),
                        None,
                        None,
                    )?;
                }
            }
            shared.emit_job(&job.id);
        }
    }
    Ok(shared.store.get_job(&job.id)?.expect("job just inserted"))
}

fn pick_engine<'a>(
    shared: &'a Shared,
    requested: Option<&str>,
    task: Option<&str>,
    feature: Option<&str>,
    require_installed: bool,
) -> Result<&'a EngineSpec, ApiError> {
    let reg = &shared.registry;
    let spec = match requested {
        Some(id) => reg
            .get(id)
            .ok_or_else(|| ApiError::bad(format!("unknown engine {id:?}; see engines_list")))?,
        None => {
            let task = task.expect("a task when no engine is named");
            reg.default_for(task, feature, &shared.paths, &shared.cfg)
                .ok_or_else(|| {
                    let what = feature.map(|f| format!(" with {f}")).unwrap_or_default();
                    ApiError::conflict(format!(
                        "no installed engine can do {task:?}{what}; see engines_list and install one with engines_pull"
                    ))
                })?
        }
    };
    if let Some(task) = task.filter(|t| !spec.supports(t)) {
        return Err(ApiError::bad(format!(
            "engine {} cannot do {task:?} (it supports {:?})",
            spec.id, spec.tasks
        )));
    }
    if !reg.is_allowed(spec, &shared.cfg) {
        return Err(ApiError::forbidden(format!(
            "engine {} is licensed for non-commercial use only ({}). Set allow_noncommercial = true \
             in {} to enable it; its outputs will be labelled.",
            spec.id,
            spec.license,
            shared.paths.config().display()
        )));
    }
    if require_installed && !reg.is_installed(spec, &shared.paths) {
        return Err(ApiError::conflict(format!(
            "engine {} is not installed ({:.1} GB download); install it with engines_pull",
            spec.id,
            spec.download_gb()
        )));
    }
    Ok(spec)
}

/// Merge engine defaults < style, angle and camera presets < request, then derive size, frames
/// and seed. `init_dims` is the start/edited image's size, when there is one.
fn resolve_params(
    shared: &Shared,
    spec: &EngineSpec,
    task: &str,
    req: &Map<String, Value>,
    init_dims: Option<(u32, u32)>,
    voice_sample: bool,
) -> Result<Value, ApiError> {
    let mut p: Map<String, Value> = spec.defaults.clone();

    let presets = shared.presets.current();
    let mut suffixes: Vec<String> = Vec::new();
    for kind in ["style", "angle", "camera"] {
        let Some(id) = req.get(kind).and_then(Value::as_str) else {
            continue;
        };
        let preset = presets.get(kind, id).ok_or_else(|| {
            ApiError::bad(format!(
                "unknown {kind} preset {id:?}; see presets_list kind {kind:?}"
            ))
        })?;
        if !preset.applies_to.is_empty() && !preset.applies_to.iter().any(|t| t == task) {
            return Err(ApiError::bad(format!(
                "{kind} preset {id:?} applies to {:?}, not {task}",
                preset.applies_to
            )));
        }
        for (k, v) in &preset.params {
            p.insert(k.clone(), v.clone());
        }
        if let Some(neg) = &preset.negative_prompt {
            p.insert("negative_prompt".into(), json!(neg));
        }
        if let Some(suffix) = preset
            .prompt_suffix
            .as_deref()
            .filter(|x| !x.trim().is_empty())
        {
            suffixes.push(suffix.to_string());
        }
    }
    if !suffixes.is_empty() {
        p.insert("style_suffix".into(), json!(suffixes.join(", ")));
    }
    for (k, v) in req {
        if !v.is_null() {
            p.insert(k.clone(), v.clone());
        }
    }

    // Prompt: apply the style suffix once, keep the user's original for the record.
    let prompt_key = if task == "edit" {
        "instruction"
    } else {
        "prompt"
    };
    if let Some(suffix) = p
        .remove("style_suffix")
        .and_then(|s| s.as_str().map(str::to_string))
        && let Some(text) = p
            .get(prompt_key)
            .and_then(Value::as_str)
            .map(str::to_string)
    {
        // Characters may already have recorded the user's original wording.
        let original = format!("{prompt_key}_original");
        if !p.contains_key(&original) {
            p.insert(original, json!(text));
        }
        p.insert(prompt_key.into(), json!(append_phrase(&text, &suffix)));
    }
    if matches!(task, "t2i" | "edit" | "t2v" | "i2v" | "music")
        && p.get(prompt_key)
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(ApiError::bad(format!("{prompt_key} is required")));
    }

    if task == "tts" {
        speech_params(&mut p, req, spec, voice_sample)?;
    }
    if task == "music" {
        music_params(&mut p, spec)?;
    }
    if task == "lipsync" {
        lipsync_params(&mut p, spec, init_dims)?;
    }
    if task == "t2i" {
        let (w, h) = size_for(&p, spec)?;
        p.insert("width".into(), json!(w));
        p.insert("height".into(), json!(h));
    }
    if matches!(task, "t2v" | "i2v") {
        let (w, h) = video_size_for(&p, spec, init_dims)?;
        p.insert("width".into(), json!(w));
        p.insert("height".into(), json!(h));
        let (frames, fps) = match p.get("_soundtrack_s").and_then(Value::as_f64) {
            Some(len) => soundtrack_frames(&mut p, req, spec, len)?,
            None => frames_for(&p, spec)?,
        };
        p.insert("frames".into(), json!(frames));
        p.insert("fps".into(), json!(fps));
        p.insert(
            "duration_s".into(),
            json!(((frames as f64 / fps) * 100.0).round() / 100.0),
        );
    }
    p.remove("aspect");
    p.remove("_soundtrack_s");
    p.remove("_soundtrack_pauses");

    if p.get("seed").and_then(Value::as_i64).is_none() {
        p.insert("seed".into(), json!(random_seed()));
    }
    p.insert("task".into(), json!(task));
    Ok(Value::Object(p))
}

fn size_for(p: &Map<String, Value>, spec: &EngineSpec) -> Result<(u32, u32), ApiError> {
    let get = |k: &str| p.get(k).and_then(Value::as_u64).map(|v| v as u32);
    // An explicit aspect wins over width/height (engine defaults also carry width/height).
    let (mut w, mut h) = match p.get("aspect").and_then(Value::as_str) {
        Some(aspect) => {
            let (_, w, h) = ASPECTS
                .iter()
                .find(|(a, _, _)| *a == aspect)
                .ok_or_else(|| {
                    let known: Vec<&str> = ASPECTS.iter().map(|(a, _, _)| *a).collect();
                    ApiError::bad(format!("unknown aspect {aspect:?}; use one of {known:?}"))
                })?;
            (*w, *h)
        }
        None => (get("width").unwrap_or(1024), get("height").unwrap_or(1024)),
    };
    let multiple = spec.limit_u32("multiple_of").unwrap_or(16).max(1);
    w = (w / multiple).max(1) * multiple;
    h = (h / multiple).max(1) * multiple;
    let max_w = spec.limit_u32("max_width").unwrap_or(2048);
    let max_h = spec.limit_u32("max_height").unwrap_or(2048);
    if w > max_w || h > max_h {
        return Err(ApiError::bad(format!(
            "{w}x{h} exceeds {}'s limit of {max_w}x{max_h}",
            spec.id
        )));
    }
    Ok((w, h))
}

/// Append a preset phrase: after a full sentence it becomes its own sentence ("... room.
/// The camera is locked off ..."), otherwise it continues the list ("a fox, cinematic").
fn append_phrase(text: &str, phrase: &str) -> String {
    let text = text.trim_end();
    if text.ends_with(['.', '!', '?']) {
        let mut chars = phrase.chars();
        let cap: String = chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        let end = if cap.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        format!("{text} {cap}{end}")
    } else {
        format!("{text}, {phrase}")
    }
}

/// Parse "16:9" into (16, 9).
fn parse_aspect(a: &str) -> Option<(f64, f64)> {
    let (x, y) = a.split_once(':')?;
    let (x, y): (f64, f64) = (x.trim().parse().ok()?, y.trim().parse().ok()?);
    (x > 0.0 && y > 0.0 && x / y <= 4.0 && y / x <= 4.0).then_some((x, y))
}

/// Video frame size: explicit width/height, else the aspect (or the start image's shape,
/// else 16:9) at the engine's `long_side` (default 768), rounded to its multiple.
fn video_size_for(
    p: &Map<String, Value>,
    spec: &EngineSpec,
    init_dims: Option<(u32, u32)>,
) -> Result<(u32, u32), ApiError> {
    let get = |k: &str| p.get(k).and_then(Value::as_u64).map(|v| v as u32);
    let multiple = spec.limit_u32("multiple_of").unwrap_or(32).max(2);
    let long = get("long_side").unwrap_or(768) as f64;
    let (w, h) = match (
        p.get("aspect").and_then(Value::as_str),
        get("width"),
        get("height"),
    ) {
        (Some(a), _, _) => {
            let (x, y) = parse_aspect(a).ok_or_else(|| {
                ApiError::bad(format!("bad aspect {a:?}; use e.g. 16:9, 9:16, 1:1, 4:5"))
            })?;
            if x >= y {
                (long, long * y / x)
            } else {
                (long * x / y, long)
            }
        }
        (None, Some(w), Some(h)) => (w as f64, h as f64),
        _ => {
            let (x, y) = init_dims
                .map(|(w, h)| (w as f64, h as f64))
                .unwrap_or((16.0, 9.0));
            if x >= y {
                (long, long * y / x)
            } else {
                (long * x / y, long)
            }
        }
    };
    let round = |v: f64| ((v / multiple as f64).round() as u32).max(1) * multiple;
    let (w, h) = (round(w), round(h));
    let max_w = spec.limit_u32("max_width").unwrap_or(1280);
    let max_h = spec.limit_u32("max_height").unwrap_or(1280);
    if w > max_w || h > max_h {
        return Err(ApiError::bad(format!(
            "{w}x{h} exceeds {}'s video limit of {max_w}x{max_h}",
            spec.id
        )));
    }
    Ok((w, h))
}

/// Frame count from `frames` or `duration_s` x fps, snapped to what the engine accepts
/// (`frame_multiple` * n + `frame_offset`, e.g. 8n+1) and capped at `max_frames`.
fn frames_for(p: &Map<String, Value>, spec: &EngineSpec) -> Result<(u32, f64), ApiError> {
    let fps = p.get("fps").and_then(Value::as_f64).unwrap_or(24.0);
    if !(1.0..=60.0).contains(&fps) {
        return Err(ApiError::bad("fps must be between 1 and 60"));
    }
    let wanted = match p.get("frames").and_then(Value::as_u64) {
        Some(f) => f as f64,
        None => {
            let d = p.get("duration_s").and_then(Value::as_f64).unwrap_or(5.0);
            if d <= 0.0 {
                return Err(ApiError::bad("duration_s must be positive"));
            }
            d * fps
        }
    };
    let m = spec.limit_u32("frame_multiple").unwrap_or(1).max(1) as f64;
    let off = spec.limit_u32("frame_offset").unwrap_or(0) as f64;
    let max = spec.limit_u32("max_frames").unwrap_or(257);
    let mut n = (((wanted - off) / m).round().max(1.0) * m + off) as u32;
    if n > max {
        n = (((max as f64 - off) / m).floor() * m + off) as u32;
    }
    if n as f64 > wanted * 1.5 + m || (n as f64) < 2.0 {
        return Err(ApiError::bad(format!(
            "{} cannot make a clip that short",
            spec.id
        )));
    }
    Ok((n, fps))
}

/// Frames for a clip made to a soundtrack: it starts at `soundtrack_in_s` and covers the
/// rest of the audio (or `duration_s`, if asked), snapped *down* so the audio always lasts
/// the whole clip, and capped at the engine's longest clip. Records where the clip ends in
/// the audio (`soundtrack_out_s`) and, when audio is left over, how to continue.
fn soundtrack_frames(
    p: &mut Map<String, Value>,
    req: &Map<String, Value>,
    spec: &EngineSpec,
    len: f64,
) -> Result<(u32, f64), ApiError> {
    let fps = p.get("fps").and_then(Value::as_f64).unwrap_or(24.0);
    if !(1.0..=60.0).contains(&fps) {
        return Err(ApiError::bad("fps must be between 1 and 60"));
    }
    let start = p
        .get("soundtrack_in_s")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if start < 0.0 || start >= len {
        return Err(ApiError::bad(format!(
            "soundtrack_in_s {start} is outside the soundtrack (0-{len:.2} s)"
        )));
    }
    let avail = len - start;
    let asked = req
        .get("frames")
        .and_then(Value::as_f64)
        .map(|f| f / fps)
        .or_else(|| req.get("duration_s").and_then(Value::as_f64));
    if let Some(d) = asked {
        if d <= 0.0 {
            return Err(ApiError::bad("duration_s must be positive"));
        }
        if d > avail + 0.01 {
            return Err(ApiError::bad(format!(
                "duration_s {d} is longer than the soundtrack from {start} s ({avail:.2} s left)"
            )));
        }
    }
    let wanted = asked.unwrap_or(avail).min(avail);
    let m = spec.limit_u32("frame_multiple").unwrap_or(1).max(1) as f64;
    let off = spec.limit_u32("frame_offset").unwrap_or(0) as f64;
    let max = spec.limit_u32("max_frames").unwrap_or(257) as f64;
    let snap = |f: f64| ((f - off) / m).floor().max(0.0) * m + off;
    let mut n = snap((wanted * fps + 1e-6).min(max));
    let pauses: Vec<(f64, f64)> = p
        .get("_soundtrack_pauses")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    // Too long for one clip: end inside the last pause that fits (in its second half, so
    // clips stay long), not mid-word.
    if asked.is_none() && avail * fps > max {
        let best = pauses
            .iter()
            .rev()
            .filter_map(|&(ps, pe)| {
                let k = snap(((pe - start) * fps + 1e-6).min(max));
                let end = start + k / fps;
                (end >= ps + 0.04 && k >= max / 2.0).then_some(k)
            })
            .next();
        if let Some(k) = best {
            n = k;
        }
    }
    if n < m + off || n < 2.0 {
        return Err(ApiError::bad(format!(
            "the soundtrack from {start} s is too short for a clip ({avail:.2} s; at least {:.2} s)",
            (m + off) / fps
        )));
    }
    let end = start + n / fps;
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    p.insert("soundtrack_in_s".into(), json!(round(start)));
    p.insert("soundtrack_out_s".into(), json!(round(end)));
    // Worth another clip only if what is left is long enough for one and not just the
    // silence at the end of the file.
    let shortest = (m + off).max(2.0) / fps;
    let silent_tail = pauses
        .iter()
        .any(|&(ps, pe)| ps <= end + 0.05 && pe >= len - 0.05);
    if asked.is_none() && len - end >= shortest && !silent_tail {
        p.insert(
            "soundtrack_note".into(),
            json!(format!(
                "The soundtrack is {len:.2} s; this clip covers {start:.2}-{end:.2} s of it (the \
                 longest clip is {:.1} s). Make the next clip with soundtrack_in_s={} and join them \
                 with video_assemble: the clips muted, cut end to end, with the whole soundtrack \
                 as one voice track.",
                max / fps,
                round(end)
            )),
        );
    }
    Ok((n as u32, fps))
}

/// What lip-sync needs to know about its inputs at submit time: the video's length and
/// frame rate, and the audio's length.
fn lipsync_inputs(
    shared: &Shared,
    inputs: &[InputRef],
    params: &mut Map<String, Value>,
) -> Result<(), ApiError> {
    for (role, key) in [("init", "_video_s"), ("soundtrack", "_audio_s")] {
        let Some(i) = inputs.iter().find(|i| i.role == role) else {
            continue;
        };
        let asset = shared
            .store
            .get_asset(&i.asset_id)?
            .ok_or_else(|| ApiError::bad(format!("unknown asset {}", i.asset_id)))?;
        let len = asset
            .duration_s
            .ok_or_else(|| ApiError::bad(format!("{} has no known length", i.asset_id)))?;
        params.insert(key.into(), json!(len));
        if role == "init"
            && let Some(fps) = asset.meta.get("fps").and_then(Value::as_f64)
        {
            params.insert("_video_fps".into(), json!(fps));
        }
    }
    Ok(())
}

/// Lip-sync: the stretch of audio to say (`audio_in_s`-`audio_out_s`), the output's frame
/// rate, frame count and size (the video's, capped), and a note when the lengths differ.
fn lipsync_params(
    p: &mut Map<String, Value>,
    spec: &EngineSpec,
    dims: Option<(u32, u32)>,
) -> Result<(), ApiError> {
    let num = |p: &mut Map<String, Value>, k: &str| p.remove(k).and_then(|v| v.as_f64());
    let video_s =
        num(p, "_video_s").ok_or_else(|| ApiError::bad("the video has no known length"))?;
    let video_fps = num(p, "_video_fps").unwrap_or(25.0);
    let audio_s =
        num(p, "_audio_s").ok_or_else(|| ApiError::bad("the audio has no known length"))?;
    let (w0, h0) = dims.ok_or_else(|| ApiError::bad("the video has no known size"))?;
    let fps = p
        .get("fps")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| video_fps.clamp(1.0, 60.0));
    if !(1.0..=60.0).contains(&fps) {
        return Err(ApiError::bad("fps must be between 1 and 60"));
    }
    let start = p.get("audio_in_s").and_then(Value::as_f64).unwrap_or(0.0);
    let end = p
        .get("audio_out_s")
        .and_then(Value::as_f64)
        .unwrap_or(audio_s);
    if start < 0.0 || start >= audio_s {
        return Err(ApiError::bad(format!(
            "audio_in_s {start} is outside the audio (0-{audio_s:.2} s)"
        )));
    }
    if end > audio_s + 0.01 {
        return Err(ApiError::bad(format!(
            "audio_out_s {end} is past the end of the audio ({audio_s:.2} s)"
        )));
    }
    let len = end.min(audio_s) - start;
    if len < 0.2 {
        return Err(ApiError::bad(
            "audio_out_s must be at least 0.2 s after audio_in_s",
        ));
    }
    let max = spec.limit_u32("max_seconds").unwrap_or(120) as f64;
    if len > max + 0.01 {
        return Err(ApiError::bad(format!(
            "{} lip-syncs at most {max} s at a time ({len:.1} s asked): do it in parts with \
             audio_in_s/audio_out_s and join them with video_assemble",
            spec.id
        )));
    }
    let frames = ((len * fps + 1e-6).floor() as u32).max(1);
    let cap = spec.limit_u32("max_long_side").unwrap_or(1920) as f64;
    let scale = (cap / w0.max(h0) as f64).min(1.0);
    let even = |v: u32| ((v as f64 * scale / 2.0).round() as u32).max(1) * 2;
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    let out = start + frames as f64 / fps;
    p.insert("width".into(), json!(even(w0)));
    p.insert("height".into(), json!(even(h0)));
    p.insert("fps".into(), json!(fps));
    p.insert("frames".into(), json!(frames));
    p.insert(
        "duration_s".into(),
        json!(((frames as f64 / fps) * 100.0).round() / 100.0),
    );
    p.insert("audio_in_s".into(), json!(round(start)));
    p.insert("audio_out_s".into(), json!(round(out)));
    let note = if len > video_s + 0.05 {
        Some(format!(
            "The audio ({len:.1} s) is longer than the video ({video_s:.1} s), so the video \
             plays forward and then backward to cover it. A video at least as long as the \
             audio looks more natural."
        ))
    } else if video_s > len + 0.5 {
        Some(format!(
            "The video is {video_s:.1} s and the audio {len:.1} s, so the result is the first \
             {len:.1} s of the video. To keep the rest, add the original after it in \
             video_assemble with in_s={}.",
            round(frames as f64 / fps)
        ))
    } else {
        None
    };
    if let Some(n) = note {
        p.insert("lipsync_note".into(), json!(n));
    }
    Ok(())
}

/// The kinds of file each job kind takes as input.
fn check_input_kinds(shared: &Shared, kind: &str, inputs: &[InputRef]) -> Result<(), ApiError> {
    for i in inputs {
        let Some(asset) = shared.store.get_asset(&i.asset_id)? else {
            continue;
        };
        let ok: &[&str] = match (kind, i.role.as_str()) {
            ("audio.transcribe", _) => &["audio", "video"],
            ("audio.speech", "voice") => &["audio", "video"],
            ("audio.speech" | "audio.music", _) => &[],
            ("video.generate", "soundtrack") => &["audio", "video"],
            // A video continues from its last frame.
            ("video.generate", "init") => &["image", "video"],
            ("video.lipsync", "init") => &["video"],
            ("video.lipsync", "soundtrack") => &["audio", "video"],
            ("engine.pull", _) => &[],
            _ => &["image"],
        };
        if !ok.contains(&asset.kind.as_str()) {
            let want = if ok.is_empty() {
                "no input files".to_string()
            } else {
                ok.join(" or ")
            };
            return Err(ApiError::bad(format!(
                "{kind} takes {want} as {}; {} is {}",
                i.role, asset.id, asset.kind
            )));
        }
    }
    Ok(())
}

/// Speech: work out how the voice is chosen. A voice sample means cloning, a description
/// means designing a new voice, otherwise one of the engine's preset voices.
fn speech_params(
    p: &mut Map<String, Value>,
    req: &Map<String, Value>,
    spec: &EngineSpec,
    voice_sample: bool,
) -> Result<(), ApiError> {
    let text = p.get("text").and_then(Value::as_str).unwrap_or("").trim();
    if text.is_empty() {
        return Err(ApiError::bad("text is required"));
    }
    let max_chars = spec.limit_u32("max_chars").unwrap_or(4000) as usize;
    if text.chars().count() > max_chars {
        return Err(ApiError::bad(format!(
            "text is longer than {}'s limit of {max_chars} characters; split it into several clips",
            spec.id
        )));
    }
    let nonempty = |m: &Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let described = nonempty(p, "voice_description");
    let asked_voice = nonempty(req, "voice");
    let mode = match (voice_sample, &described) {
        (true, Some(_)) => {
            return Err(ApiError::bad(
                "give either a voice sample (cloning) or a voice_description, not both",
            ));
        }
        (true, None) => "clone",
        (false, Some(_)) => "design",
        (false, None) => "preset",
    };
    if mode != "preset" {
        if asked_voice.is_some() {
            return Err(ApiError::bad(format!(
                "voice names a preset voice; it cannot be combined with {}",
                if mode == "clone" {
                    "a voice sample"
                } else {
                    "voice_description"
                }
            )));
        }
        p.remove("voice");
    } else {
        let voice = nonempty(p, "voice")
            .ok_or_else(|| ApiError::bad("give a voice, a voice_description or a voice sample"))?
            .to_lowercase();
        if let Some(known) = spec.limits.get("voices").and_then(Value::as_array) {
            let names: Vec<&str> = known.iter().filter_map(Value::as_str).collect();
            if !names.contains(&voice.as_str()) {
                return Err(ApiError::bad(format!(
                    "unknown voice {voice:?}; {} has {names:?}, or describe one with voice_description",
                    spec.id
                )));
            }
        }
        p.insert("voice".into(), json!(voice));
    }
    p.insert("mode".into(), json!(mode));
    Ok(())
}

/// Music: length within the engine's range, instrumental when there are no lyrics.
fn music_params(p: &mut Map<String, Value>, spec: &EngineSpec) -> Result<(), ApiError> {
    let d = p.get("duration_s").and_then(Value::as_f64).unwrap_or(30.0);
    let min = spec.limit_u32("min_duration_s").unwrap_or(10) as f64;
    let max = spec.limit_u32("max_duration_s").unwrap_or(240) as f64;
    if !(min..=max).contains(&d) {
        return Err(ApiError::bad(format!(
            "duration_s must be between {min} and {max} for {}",
            spec.id
        )));
    }
    p.insert("duration_s".into(), json!(d));
    if let Some(bpm) = p.get("bpm").filter(|v| !v.is_null()) {
        match bpm.as_u64() {
            Some(b) if (30..=300).contains(&b) => {}
            _ => return Err(ApiError::bad("bpm must be a whole number from 30 to 300")),
        }
    }
    let lyrics = p
        .get("lyrics")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    // Instrumentals are cut to the exact length (with a fade); songs keep their own ending
    // so they do not stop mid-line, unless asked otherwise.
    let default_fit = if lyrics.is_empty() {
        "exact"
    } else {
        "natural"
    };
    let fit = p
        .get("fit")
        .and_then(Value::as_str)
        .unwrap_or(default_fit)
        .to_string();
    if !matches!(fit.as_str(), "exact" | "natural") {
        return Err(ApiError::bad("fit is \"exact\" or \"natural\""));
    }
    p.insert("fit".into(), json!(fit));
    p.insert("instrumental".into(), json!(lyrics.is_empty()));
    p.insert("lyrics".into(), json!(lyrics));
    Ok(())
}

fn random_seed() -> u64 {
    crate::util::random_u64() & 0x7fff_ffff
}

/// Crop/resize in-process with the native media code.
fn run_light(shared: &Shared, job: &Job, op: &str) -> anyhow::Result<()> {
    let init = job
        .inputs
        .iter()
        .find(|i| i.role == "init")
        .expect("validated");
    let src = shared
        .store
        .get_asset(&init.asset_id)?
        .ok_or_else(|| anyhow::anyhow!("asset {} not found", init.asset_id))?;
    if src.kind != "image" {
        anyhow::bail!("{op} works on images; {} is a {}", src.id, src.kind);
    }
    let img = media::decode(&PathBuf::from(&src.path))?;
    let p = &job.params;
    let num = |k: &str| p.get(k).and_then(Value::as_u64).map(|v| v as u32);
    let out = match op {
        "crop" => media::crop(
            &img,
            num("x").unwrap_or(0),
            num("y").unwrap_or(0),
            num("width").ok_or_else(|| anyhow::anyhow!("crop needs width"))?,
            num("height").ok_or_else(|| anyhow::anyhow!("crop needs height"))?,
        )?,
        "resize" => media::resize_spec(
            &img,
            num("width"),
            num("height"),
            p.get("scale").and_then(Value::as_f64),
        )?,
        _ => unreachable!(),
    };
    let dir = shared.paths.job_tmp(&job.id);
    std::fs::create_dir_all(&dir)?;
    let ext = if out.color().has_alpha() || src.mime == "image/png" {
        "png"
    } else {
        "jpg"
    };
    let dest = dir.join(format!("{op}.{ext}"));
    if ext == "jpg" {
        let rgb = image::DynamicImage::ImageRgb8(out.to_rgb8());
        rgb.save_with_format(&dest, image::ImageFormat::Jpeg)?;
    } else {
        out.save_with_format(&dest, image::ImageFormat::Png)?;
    }
    let asset = shared.library.ingest(
        &dest,
        false,
        Provenance {
            job_id: Some(job.id.clone()),
            origin: "transformed".into(),
            prompt: src.prompt.clone(),
            seed: src.seed,
            engine: None,
            license: src.license.clone(),
            engine_commercial_ok: true,
            parents: job.inputs.clone(),
            meta: json!({"op": op}),
            params: Some(job.params.clone()),
            ..Default::default()
        },
    )?;
    let _ = std::fs::remove_dir_all(&dir);
    shared.emit_asset(&asset);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::tests::spec;

    #[test]
    fn size_from_aspect_and_explicit_dims() {
        let s = spec("e", &["t2i"], true, 0);
        let mut p = Map::new();
        p.insert("aspect".into(), json!("16:9"));
        assert_eq!(size_for(&p, &s).unwrap(), (1344, 768));
        let mut p = Map::new();
        p.insert("width".into(), json!(1000));
        p.insert("height".into(), json!(500));
        assert_eq!(size_for(&p, &s).unwrap(), (992, 496));
        let mut p = Map::new();
        p.insert("width".into(), json!(4096));
        p.insert("height".into(), json!(4096));
        assert!(size_for(&p, &s).is_err());
        let mut p = Map::new();
        p.insert("aspect".into(), json!("7:3"));
        assert!(size_for(&p, &s).is_err());
    }

    fn video_spec() -> EngineSpec {
        let mut s = spec("v", &["t2v", "i2v"], true, 0);
        for (k, v) in [
            ("multiple_of", 32),
            ("max_width", 1280),
            ("max_height", 1280),
            ("max_frames", 257),
            ("frame_multiple", 8),
            ("frame_offset", 1),
        ] {
            s.limits.insert(k.into(), json!(v));
        }
        s
    }

    fn params(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn video_size_from_aspect_start_image_or_default() {
        let s = video_spec();
        assert_eq!(
            video_size_for(&params(json!({"aspect": "16:9"})), &s, None).unwrap(),
            (768, 448)
        );
        assert_eq!(
            video_size_for(&params(json!({"aspect": "9:16"})), &s, None).unwrap(),
            (448, 768)
        );
        assert_eq!(
            video_size_for(
                &params(json!({"aspect": "1:1", "long_side": 512})),
                &s,
                None
            )
            .unwrap(),
            (512, 512)
        );
        // No aspect: follow the start image (4:5 portrait).
        assert_eq!(
            video_size_for(&params(json!({})), &s, Some((896, 1120))).unwrap(),
            (608, 768)
        );
        assert_eq!(
            video_size_for(&params(json!({})), &s, None).unwrap(),
            (768, 448)
        );
        assert_eq!(
            video_size_for(&params(json!({"width": 1000, "height": 500})), &s, None).unwrap(),
            (992, 512)
        );
        assert!(video_size_for(&params(json!({"aspect": "16:0"})), &s, None).is_err());
        assert!(video_size_for(&params(json!({"width": 2000, "height": 500})), &s, None).is_err());
    }

    #[test]
    fn lipsync_covers_the_audio_at_the_videos_rate_and_size() {
        let mut s = spec("lips", &["lipsync"], true, 0);
        s.limits.insert("max_seconds".into(), json!(60));
        s.limits.insert("max_long_side".into(), json!(1920));
        let run = |p: Value, dims: (u32, u32)| {
            let mut p = params(p);
            lipsync_params(&mut p, &s, Some(dims)).map(|()| p)
        };
        // The whole line at the video's own rate; the video is longer, so it is cut.
        let p = run(
            json!({ "_video_s": 10.0, "_video_fps": 25.0, "_audio_s": 4.27 }),
            (1080, 1920),
        )
        .unwrap();
        assert_eq!(
            (p["fps"].clone(), p["frames"].clone()),
            (json!(25.0), json!(106))
        );
        assert_eq!(
            (p["width"].clone(), p["height"].clone()),
            (json!(1080), json!(1920))
        );
        assert_eq!(p["audio_in_s"], json!(0.0));
        assert_eq!(p["audio_out_s"], json!(4.24));
        assert!(p["lipsync_note"].as_str().unwrap().contains("in_s=4.24"));
        assert!(p.get("_video_s").is_none() && p.get("_audio_s").is_none());
        // A stretch of a longer line, on a shorter video: it loops. 4K is scaled down.
        let p = run(
            json!({ "_video_s": 3.0, "_video_fps": 24.0, "_audio_s": 30.0,
                    "audio_in_s": 2.0, "audio_out_s": 8.0 }),
            (3840, 2160),
        )
        .unwrap();
        assert_eq!(p["frames"], json!(144));
        assert_eq!(
            (p["width"].clone(), p["height"].clone()),
            (json!(1920), json!(1080))
        );
        assert!(p["lipsync_note"].as_str().unwrap().contains("backward"));
        // Lengths that match closely: no note.
        let p = run(
            json!({ "_video_s": 5.0, "_video_fps": 30.0, "_audio_s": 4.9 }),
            (720, 720),
        )
        .unwrap();
        assert!(p.get("lipsync_note").is_none());
        // Mistakes.
        let base = json!({ "_video_s": 5.0, "_audio_s": 4.0 });
        for (extra, want) in [
            (json!({ "audio_in_s": 4.5 }), "outside the audio"),
            (json!({ "audio_out_s": 9.0 }), "past the end"),
            (
                json!({ "audio_in_s": 1.0, "audio_out_s": 1.1 }),
                "at least 0.2 s",
            ),
            (json!({ "fps": 90 }), "fps"),
        ] {
            let mut p = base.clone();
            p.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let e = run(p, (640, 640)).unwrap_err();
            assert!(format!("{e:?}").contains(want), "{e:?}");
        }
        let long = json!({ "_video_s": 90.0, "_audio_s": 90.0 });
        assert!(format!("{:?}", run(long, (640, 640)).unwrap_err()).contains("in parts"));
    }

    #[test]
    fn soundtrack_clips_cover_the_audio_and_break_at_pauses() {
        let s = video_spec();
        let run = |p: Value, req: Value, len: f64| {
            let mut p = params(p);
            let r = soundtrack_frames(&mut p, &params(req), &s, len);
            r.map(|(n, _)| (n, p))
        };
        // A short line: the whole of it, snapped down so the audio outlasts the clip.
        let (n, p) = run(json!({}), json!({}), 3.84).unwrap();
        assert_eq!(n, 89);
        assert_eq!(p["soundtrack_out_s"], json!(3.708));
        assert!(p.get("soundtrack_note").is_none());
        // Too long for one clip (257 frames = 10.7 s): ends in the last pause that fits.
        let pauses = json!([[3.0, 3.3], [7.9, 8.3], [10.2, 10.4], [12.0, 12.5]]);
        let (n, p) = run(json!({ "_soundtrack_pauses": pauses }), json!({}), 15.0).unwrap();
        assert_eq!(n, 249);
        assert_eq!(p["soundtrack_out_s"], json!(10.375));
        assert!(
            p["soundtrack_note"]
                .as_str()
                .unwrap()
                .contains("soundtrack_in_s=10.375")
        );
        // No pause in reach: the longest clip.
        let (n, _) = run(
            json!({ "_soundtrack_pauses": [[1.0, 1.2]] }),
            json!({}),
            15.0,
        )
        .unwrap();
        assert_eq!(n, 257);
        // Continuing: the rest fits, so no note.
        let (n, p) = run(json!({ "soundtrack_in_s": 10.375 }), json!({}), 15.0).unwrap();
        assert_eq!((n, p.get("soundtrack_note")), (105, None));
        // What is left is only the silence at the end, or too short for a clip: no note.
        let (n, p) = run(
            json!({ "_soundtrack_pauses": [[10.5, 11.2]] }),
            json!({}),
            11.2,
        )
        .unwrap();
        assert_eq!((n, p.get("soundtrack_note")), (257, None));
        let (_, p) = run(json!({}), json!({}), 10.95).unwrap();
        assert!(p.get("soundtrack_note").is_none());
        // A shorter clip on request, but never longer than the audio.
        let (n, _) = run(json!({}), json!({ "duration_s": 2.0 }), 15.0).unwrap();
        assert_eq!(n, 41);
        assert!(run(json!({}), json!({ "duration_s": 5.0 }), 3.0).is_err());
        assert!(run(json!({ "soundtrack_in_s": 3.0 }), json!({}), 3.2).is_err());
    }

    #[test]
    fn frames_snap_to_the_engine_rule() {
        let s = video_spec();
        // 5 s at 24 fps = 120 -> nearest 8n+1 = 121.
        assert_eq!(
            frames_for(&params(json!({"duration_s": 5.0, "fps": 24})), &s).unwrap(),
            (121, 24.0)
        );
        assert_eq!(
            frames_for(&params(json!({"frames": 50})), &s).unwrap().0,
            49
        );
        // Capped at max_frames.
        assert_eq!(
            frames_for(&params(json!({"duration_s": 60.0})), &s)
                .unwrap()
                .0,
            257
        );
        assert!(frames_for(&params(json!({"duration_s": 0.0})), &s).is_err());
        assert!(frames_for(&params(json!({"fps": 120})), &s).is_err());
    }

    fn tts_spec() -> EngineSpec {
        let mut s = spec("tts", &["tts"], true, 0);
        s.limits
            .insert("voices".into(), json!(["ryan", "aiden", "serena"]));
        s.limits.insert("max_chars".into(), json!(40));
        s.defaults.insert("voice".into(), json!("ryan"));
        s
    }

    #[test]
    fn speech_picks_preset_design_or_clone() {
        let s = tts_spec();
        let run = |req: Value, sample: bool| {
            let req = params(req);
            let mut p = s.defaults.clone();
            p.extend(req.clone());
            speech_params(&mut p, &req, &s, sample).map(|_| p)
        };
        let p = run(json!({"text": "Hello there."}), false).unwrap();
        assert_eq!(
            (p["mode"].as_str(), p["voice"].as_str()),
            (Some("preset"), Some("ryan"))
        );
        let p = run(json!({"text": "Hi", "voice": "Aiden"}), false).unwrap();
        assert_eq!(p["voice"], "aiden");
        let p = run(
            json!({"text": "Hi", "voice_description": "a warm low voice"}),
            false,
        )
        .unwrap();
        assert_eq!(p["mode"], "design");
        assert!(
            p.get("voice").is_none(),
            "the default preset voice is dropped"
        );
        let p = run(json!({"text": "Hi"}), true).unwrap();
        assert_eq!(p["mode"], "clone");
        assert!(run(json!({"text": "Hi", "voice": "nobody"}), false).is_err());
        assert!(run(json!({"text": "Hi", "voice": "aiden"}), true).is_err());
        assert!(run(json!({"text": "Hi", "voice_description": "x"}), true).is_err());
        assert!(run(json!({"text": "  "}), false).is_err());
        assert!(run(json!({"text": "x".repeat(41)}), false).is_err());
    }

    #[test]
    fn music_lengths_and_instrumental() {
        let s = spec("m", &["music"], true, 0);
        let mut p = params(json!({"duration_s": 45, "lyrics": "  "}));
        music_params(&mut p, &s).unwrap();
        assert_eq!(p["instrumental"], true);
        let mut p = params(json!({"lyrics": "[verse]\nla la", "bpm": 120}));
        music_params(&mut p, &s).unwrap();
        assert_eq!(
            (p["instrumental"].as_bool(), p["duration_s"].as_f64()),
            (Some(false), Some(30.0))
        );
        assert!(music_params(&mut params(json!({"duration_s": 5})), &s).is_err());
        assert!(music_params(&mut params(json!({"duration_s": 600})), &s).is_err());
        assert!(music_params(&mut params(json!({"bpm": 12})), &s).is_err());
        assert!(music_params(&mut params(json!({"fit": "loose"})), &s).is_err());
        let mut p = params(json!({}));
        music_params(&mut p, &s).unwrap();
        assert_eq!(p["fit"], "exact");
        let mut p = params(json!({"lyrics": "[chorus]\nla"}));
        music_params(&mut p, &s).unwrap();
        assert_eq!(p["fit"], "natural", "songs keep their ending");
    }

    #[test]
    fn preset_phrases_join_sentences_or_lists() {
        assert_eq!(
            append_phrase("a fox in snow", "cinematic"),
            "a fox in snow, cinematic"
        );
        assert_eq!(
            append_phrase("A quiet room. ", "the camera is locked off"),
            "A quiet room. The camera is locked off."
        );
    }
}
