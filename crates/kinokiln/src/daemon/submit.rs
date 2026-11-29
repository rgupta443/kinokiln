//! Turning a request into a queued job: resolve inputs, pick and check the engine, merge
//! defaults and presets, fix the seed. The stored `params` are enough to reproduce a result.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::{ApiError, Shared, characters};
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
}

pub fn submit(shared: &Shared, req: NewJob) -> Result<Job, ApiError> {
    let plan = match req.kind.as_str() {
        "image.generate" => Plan::Engine { task: "t2i".into() },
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
        "engine.pull" => Plan::Pull,
        other => return Err(ApiError::bad(format!("unknown job kind {other:?}"))),
    };
    if !req.characters.is_empty() && !matches!(plan, Plan::Engine { .. }) {
        return Err(ApiError::bad(
            "characters apply to image generation and editing only",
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
        assets: vec![],
    };

    match plan {
        Plan::Engine { task } => {
            let chars = characters::load(shared, &req.characters)?;
            let wants_refs = job.inputs.iter().any(|i| i.role == "reference");
            let feature = if wants_refs {
                Some("reference_image")
            } else {
                characters::needed_feature(&chars)
            };
            let spec = pick_engine(shared, req.engine.as_deref(), Some(&task), feature, true)?;
            if wants_refs && !spec.has_feature("reference_image") {
                return Err(ApiError::bad(format!(
                    "engine {} does not take reference images; pick one whose features include reference_image",
                    spec.id
                )));
            }
            let mut params = req.params.clone();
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
            job.params = resolve_params(shared, spec, &task, &params)?;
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

/// Merge engine defaults < style preset < request, then derive size and seed.
fn resolve_params(
    shared: &Shared,
    spec: &EngineSpec,
    task: &str,
    req: &Map<String, Value>,
) -> Result<Value, ApiError> {
    let mut p: Map<String, Value> = spec.defaults.clone();

    if let Some(style_id) = req.get("style").and_then(Value::as_str) {
        let style = shared.presets.get("style", style_id).ok_or_else(|| {
            ApiError::bad(format!("unknown style {style_id:?}; see presets_list"))
        })?;
        for (k, v) in &style.params {
            p.insert(k.clone(), v.clone());
        }
        if let Some(neg) = &style.negative_prompt {
            p.insert("negative_prompt".into(), json!(neg));
        }
        p.insert("style_suffix".into(), json!(style.prompt_suffix));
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
        p.insert(prompt_key.into(), json!(format!("{text}, {suffix}")));
    }
    if matches!(task, "t2i" | "edit")
        && p.get(prompt_key)
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(ApiError::bad(format!("{prompt_key} is required")));
    }

    if task == "t2i" {
        let (w, h) = size_for(&p, spec)?;
        p.insert("width".into(), json!(w));
        p.insert("height".into(), json!(h));
    }
    p.remove("aspect");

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
}
