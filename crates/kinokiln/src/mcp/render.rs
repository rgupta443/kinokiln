//! Rendering daemon results for Claude: compact JSON text plus a few JPEG previews.

use base64::Engine as _;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};

use crate::models::{Asset, CharacterView, Job};

/// At most this many inline images per tool result.
pub const MAX_PREVIEWS: usize = 4;

pub fn asset_summary(a: &Asset, base: &str) -> Value {
    let mut v = json!({
        "asset_id": a.id,
        "kind": a.kind,
        "path": a.path,
        "url": format!("{base}/files/{}", a.id),
        "width": a.width,
        "height": a.height,
        "seed": a.seed,
        "engine": a.engine,
        "license": a.license,
        "commercial_ok": a.commercial_ok,
    });
    if let Some(cond) = a.meta.get("license_conditions") {
        v["license_conditions"] = cond.clone();
    }
    if a.kind == "video" {
        let o = v.as_object_mut().expect("object");
        o.insert("duration_s".into(), json!(a.duration_s));
        o.insert(
            "fps".into(),
            a.meta.get("fps").cloned().unwrap_or(Value::Null),
        );
        o.insert(
            "has_audio".into(),
            a.meta.get("has_audio").cloned().unwrap_or(Value::Null),
        );
        let note =
            a.meta.get("preview").and_then(Value::as_str).unwrap_or(
                "contact sheet: frames across the clip, left to right then top to bottom",
            );
        o.insert("preview".into(), json!(format!("the image is a {note}")));
        // An assembled video: its timeline and anything worth checking.
        for k in [
            "loudness_lufs",
            "true_peak_db",
            "captions",
            "warnings",
            "timeline",
            "motion",
        ] {
            if let Some(v) = a.meta.get(k).filter(|v| !v.is_null()) {
                o.insert(k.into(), v.clone());
            }
        }
    }
    if a.kind == "audio" {
        let o = v.as_object_mut().expect("object");
        o.remove("width");
        o.remove("height");
        o.insert("duration_s".into(), json!(a.duration_s));
        for k in ["sample_rate", "channels"] {
            o.insert(k.into(), a.meta.get(k).cloned().unwrap_or(Value::Null));
        }
        // What the engine settled on (voice, tempo, key, length fitting) and the level.
        for k in [
            "mode",
            "voice",
            "language",
            "bpm",
            "key",
            "time_signature",
            "instrumental",
            "fit",
            "trimmed_end_silence_s",
            "faded_out_s",
            "loudness_lufs",
            "true_peak_db",
        ] {
            if let Some(v) = a.meta.get(k).filter(|v| !v.is_null()) {
                o.insert(k.into(), v.clone());
            }
        }
        o.insert(
            "preview".into(),
            json!("the image is the waveform of the whole file, left to right"),
        );
    }
    if let Some(t) = a.meta.get("transcript").and_then(|t| t.get("text")) {
        v["transcript"] = t.clone();
    }
    v
}

/// A transcription job's result: the text and timed segments, with per-word timings only
/// when the request asked for them.
fn transcript(result: &Value, words: bool) -> Value {
    let mut r = result.clone();
    if let Some(segs) = r.get_mut("segments").and_then(Value::as_array_mut) {
        if !words {
            for s in segs.iter_mut() {
                if let Some(o) = s.as_object_mut() {
                    o.remove("words");
                }
            }
        }
        if segs.len() > 300 {
            segs.truncate(300);
            r["segments_truncated"] = json!(true);
        }
    }
    r
}

pub fn job_summary(j: &Job, base: &str) -> Value {
    let mut v = json!({
        "job_id": j.id,
        "kind": j.kind,
        "status": j.status,
        "engine": j.engine,
        "progress": (j.progress * 100.0).round() / 100.0,
        "stage": j.stage,
        "assets": j.assets.iter().map(|a| asset_summary(a, base)).collect::<Vec<_>>(),
    });
    let o = v.as_object_mut().unwrap();
    if let Some(e) = &j.error {
        o.insert("error".into(), json!(e));
    }
    if let Some(s) = j.run_s {
        o.insert("run_s".into(), json!((s * 10.0).round() / 10.0));
    }
    if let Some(s) = j.load_s {
        o.insert("load_s".into(), json!((s * 10.0).round() / 10.0));
    }
    if let Some(m) = j.peak_memory_gb {
        o.insert("peak_memory_gb".into(), json!((m * 10.0).round() / 10.0));
    }
    if let Some(seed) = j.params.get("seed") {
        o.insert("seed".into(), seed.clone());
    }
    // A clip made to a soundtrack: which stretch of the audio it covers, and how to go on.
    for k in [
        "soundtrack_in_s",
        "soundtrack_out_s",
        "soundtrack_note",
        "audio_in_s",
        "audio_out_s",
        "lipsync_note",
        "project",
        "project_version",
    ] {
        if let Some(v) = j.params.get(k) {
            o.insert(k.into(), v.clone());
        }
    }
    if j.kind == "video.study" {
        o.insert(
            "then".into(),
            json!(format!(
                "when it has finished, call video_study(video={}) again for the result",
                j.params["video"]
            )),
        );
    }
    if let Some(r) = &j.result {
        let words = j
            .params
            .get("words")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        o.insert("transcript".into(), transcript(r, words));
        if let Some(src) = j.inputs.iter().find(|i| i.role == "init") {
            o.insert("source_asset_id".into(), json!(src.asset_id));
        }
    }
    v
}

/// Base64 JPEG previews for up to `MAX_PREVIEWS` assets (a video's preview is its contact
/// sheet and its thumb the poster frame; audio's is a waveform).
pub fn previews<'a>(assets: impl Iterator<Item = &'a Asset>, use_thumb: bool) -> Vec<ContentBlock> {
    assets
        .filter(|a| a.thumb.is_some() || a.preview.is_some())
        .filter_map(|a| {
            let path = if use_thumb {
                a.thumb.as_ref()
            } else {
                a.preview.as_ref()
            }?;
            let bytes = std::fs::read(path).ok()?;
            Some(ContentBlock::image(
                base64::engine::general_purpose::STANDARD.encode(bytes),
                "image/jpeg",
            ))
        })
        .take(MAX_PREVIEWS)
        .collect()
}

pub fn jobs_result(jobs: &[Job], base: &str, gallery: &str, with_previews: bool) -> CallToolResult {
    let pending: Vec<&str> = jobs
        .iter()
        .filter(|j| !j.status.is_terminal())
        .map(|j| j.id.as_str())
        .collect();
    let mut body = json!({
        "jobs": jobs.iter().map(|j| job_summary(j, base)).collect::<Vec<_>>(),
        "gallery": gallery,
    });
    if !pending.is_empty() {
        body["next"] = json!(format!(
            "Still running. Call jobs_wait with job_ids {pending:?} to keep waiting."
        ));
    }
    let mut content = vec![ContentBlock::text(pretty(&body))];
    if with_previews {
        content.extend(previews(jobs.iter().flat_map(|j| j.assets.iter()), false));
    }
    let all_failed = !jobs.is_empty()
        && jobs
            .iter()
            .all(|j| j.status.is_terminal() && j.status != crate::models::JobStatus::Succeeded);
    if all_failed {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

/// A character as tools show it: what it is, its references (with paths), how to use it.
pub fn character(d: &CharacterView, base: &str) -> Value {
    let c = &d.character;
    let refs: Vec<Value> = c
        .refs
        .iter()
        .map(|r| {
            let path = d
                .ref_assets
                .iter()
                .find(|a| a.id == r.asset_id)
                .map(|a| a.path.clone());
            json!({ "asset_id": r.asset_id, "label": r.label, "path": path })
        })
        .collect();
    json!({
        "id": c.id,
        "name": c.name,
        "description": c.description,
        "refs": refs,
        "lora": c.lora,
        "tags": c.tags,
        "notes": c.notes,
        "images": d.images,
        "images_url": format!("{base}/?tag=character:{}", c.id),
        "voice": c.voice,
        "use": if c.voice.is_some() {
            format!("characters: [\"{0}\"] in image_generate or image_edit; character: \"{0}\" in speech_generate", c.id)
        } else {
            format!("characters: [\"{}\"] in image_generate or image_edit", c.id)
        },
    })
}

pub fn text(v: &Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(pretty(v))])
}

pub fn error(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

pub fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}
