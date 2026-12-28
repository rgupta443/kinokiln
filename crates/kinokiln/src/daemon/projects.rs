//! Drafts: a `video_assemble` timeline saved under a name, so an edit can be revised with
//! a few JSON Patch operations and rendered again instead of being rebuilt. Every render is
//! kept as a numbered version with the timeline it used; any version can be put back.

use serde_json::{Map, Value, json};

use super::characters::{slugify, validate_id};
use super::{ApiError, Shared};
use crate::models::{Job, Project, ProjectUpdate, ProjectVersion};
use crate::util::now;

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad(e.to_string())
}

/// The project a name or id refers to, if it exists.
fn find(shared: &Shared, key: &str) -> Result<Option<Project>, ApiError> {
    if let Some(p) = shared.store.get_project(key)? {
        return Ok(Some(p));
    }
    Ok(shared.store.get_project(&slugify(key))?)
}

pub fn get(shared: &Shared, key: &str) -> Result<Project, ApiError> {
    find(shared, key)?
        .ok_or_else(|| ApiError::not_found(format!("unknown project {key:?}; see projects_list")))
}

/// The project a name or id refers to, or a new one of that name (true; not saved yet).
pub fn find_or_new(shared: &Shared, name: &str) -> Result<(Project, bool), ApiError> {
    if let Some(p) = find(shared, name)? {
        return Ok((p, false));
    }
    let id = slugify(name);
    validate_id(&id)?;
    let p = Project {
        id,
        name: name.to_string(),
        notes: None,
        timeline: Value::Null,
        title: None,
        versions: vec![],
        created_at: now(),
        updated_at: now(),
    };
    Ok((p, true))
}

/// The timeline a `video.assemble` request renders, and its project when it names one:
/// the request's own timeline, or the project's saved one, with `patch` applied.
pub fn timeline_for(
    shared: &Shared,
    params: &Map<String, Value>,
) -> Result<(Value, Option<Project>), ApiError> {
    let given = |k: &str| params.get(k).filter(|v| !v.is_null()).cloned();
    let timeline = given("timeline");
    let patch = given("patch");
    let name = params
        .get("project")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(name) = name else {
        if patch.is_some() {
            return Err(bad(
                "patch edits a saved project's timeline: pass project as well",
            ));
        }
        let t = timeline.ok_or_else(|| bad("video.assemble needs a timeline (or a project)"))?;
        return Ok((t, None));
    };
    let (mut t, project) = match find(shared, name)? {
        Some(p) => {
            let saved = Some(&p.timeline).filter(|t| !t.is_null()).cloned();
            let t = timeline.or(saved).ok_or_else(|| {
                bad(format!(
                    "project {} has no edit yet: pass the whole timeline",
                    p.id
                ))
            })?;
            (t, p)
        }
        None => {
            let t = timeline.ok_or_else(|| {
                bad(format!(
                    "there is no project {name:?} yet: start it with the whole timeline \
                     (see projects_list for saved ones)"
                ))
            })?;
            let (p, _) = find_or_new(shared, name)?;
            (t, p)
        }
    };
    if let Some(patch) = patch {
        apply_patch(&mut t, patch)?;
    }
    Ok((t, Some(project)))
}

/// Apply JSON Patch (RFC 6902) operations, explaining a failure in terms of the timeline.
pub fn apply_patch(doc: &mut Value, patch: Value) -> Result<(), ApiError> {
    let ops: json_patch::Patch = serde_json::from_value(patch).map_err(|e| {
        bad(format!(
            "patch must be a list of JSON Patch operations such as \
             {{\"op\": \"replace\", \"path\": \"/clips/0/duration_s\", \"value\": 4}}: {e}"
        ))
    })?;
    json_patch::patch(doc, &ops).map_err(|e| {
        bad(format!(
            "patch operation {} failed: {e}. Paths count from 0 (/clips/0 is the first \
             clip); use \"add\" for a field the timeline does not have yet, and projects_list \
             to see the saved timeline",
            e.operation + 1
        ))
    })
}

/// Drop null fields, so the saved timeline shows only what was set.
fn without_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, without_nulls(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(without_nulls).collect()),
        other => other,
    }
}

/// Save the checked timeline as the project's current one and as a new version rendered
/// by `job`. Returns the version number and the render's title.
pub fn record(
    shared: &Shared,
    mut project: Project,
    timeline: Value,
    title: Option<&str>,
    job: &Job,
) -> Result<(u32, String), ApiError> {
    let timeline = without_nulls(timeline);
    let n = project.versions.last().map_or(1, |v| v.n + 1);
    if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
        project.title = Some(t.to_string());
    }
    let base = project
        .title
        .clone()
        .unwrap_or_else(|| project.name.clone());
    project.timeline = timeline.clone();
    project.versions.push(ProjectVersion {
        n,
        timeline,
        job_id: job.id.clone(),
        created_at: now(),
    });
    project.updated_at = now();
    shared.store.put_project(&project)?;
    Ok((n, format!("{base} v{n}")))
}

/// Rename, change notes or render title, put an earlier version's timeline back, or
/// delete. None when deleted.
pub fn update(shared: &Shared, key: &str, u: ProjectUpdate) -> Result<Option<Project>, ApiError> {
    let mut p = get(shared, key)?;
    if u.delete {
        shared.store.delete_project(&p.id)?;
        return Ok(None);
    }
    if let Some(name) = u.name.map(|n| n.trim().to_string()) {
        if name.is_empty() {
            return Err(bad("name cannot be empty"));
        }
        p.name = name;
    }
    if let Some(notes) = u.notes {
        p.notes = Some(notes).filter(|n| !n.trim().is_empty());
    }
    if let Some(title) = u.title {
        p.title = Some(title).filter(|t| !t.trim().is_empty());
    }
    if let Some(n) = u.revert_to {
        let v = p.versions.iter().find(|v| v.n == n).ok_or_else(|| {
            bad(format!(
                "project {} has no version {n} (it has 1-{})",
                p.id,
                p.versions.len()
            ))
        })?;
        p.timeline = v.timeline.clone();
    }
    p.updated_at = now();
    shared.store.put_project(&p)?;
    Ok(Some(p))
}

/// What a version's render came to: its job's status and video.
fn version_view(
    shared: &Shared,
    v: &ProjectVersion,
    with_timeline: bool,
) -> Result<Value, ApiError> {
    let job = shared.store.get_job(&v.job_id)?;
    let asset = shared.store.job_assets(&v.job_id)?.into_iter().next();
    let mut out = json!({
        "n": v.n,
        "created_at": v.created_at,
        "job_id": v.job_id,
        "status": job.as_ref().map(|j| j.status),
    });
    if let Some(e) = job.as_ref().and_then(|j| j.error.clone()) {
        out["error"] = json!(e);
    }
    if let Some(a) = asset {
        out["asset_id"] = json!(a.id);
        out["path"] = json!(a.path);
        out["duration_s"] = json!(a.duration_s);
    }
    if with_timeline {
        out["timeline"] = v.timeline.clone();
    }
    Ok(out)
}

/// A project as the API shows it. `full` adds the current timeline and every version
/// (with their timelines); otherwise just the latest render.
pub fn view(shared: &Shared, p: &Project, full: bool) -> Result<Value, ApiError> {
    let latest = p
        .versions
        .last()
        .map(|v| version_view(shared, v, false))
        .transpose()?;
    let mut done = false;
    for v in p.versions.iter().rev() {
        done = done || !shared.store.job_assets(&v.job_id)?.is_empty();
    }
    let mut out = json!({
        "id": p.id,
        "name": p.name,
        "notes": p.notes,
        "title": p.title,
        "versions": p.versions.len(),
        "latest": latest,
        // False for a draft: nothing has been rendered yet.
        "done": done,
        "created_at": p.created_at,
        "updated_at": p.updated_at,
        "tag": format!("project:{}", p.id),
        "changed_since_render": p.versions.last().is_none_or(|v| v.timeline != p.timeline),
    });
    if full {
        out["timeline"] = p.timeline.clone();
        out["history"] = json!(
            p.versions
                .iter()
                .map(|v| version_view(shared, v, true))
                .collect::<Result<Vec<_>, _>>()?
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_edit_the_timeline_and_explain_failures() {
        let mut t = json!({ "clips": [{ "asset": "a_1" }, { "asset": "a_2", "duration_s": 3 }],
                            "texts": [{ "text": "Hi" }] });
        apply_patch(
            &mut t,
            json!([
                { "op": "replace", "path": "/clips/1/asset", "value": "a_3" },
                { "op": "add", "path": "/clips/0/transition", "value": "dissolve" },
                { "op": "remove", "path": "/texts/0" },
                { "op": "add", "path": "/clips/-", "value": { "color": "black" } },
            ]),
        )
        .unwrap();
        assert_eq!(t["clips"][1]["asset"], "a_3");
        assert_eq!(t["clips"][0]["transition"], "dissolve");
        assert_eq!(t["texts"], json!([]));
        assert_eq!(t["clips"][2]["color"], "black");

        let e = apply_patch(
            &mut t,
            json!([{ "op": "replace", "path": "/clips/9/asset", "value": "x" }]),
        )
        .unwrap_err();
        assert!(e.1.contains("operation 1 failed"), "{}", e.1);
        let e = apply_patch(&mut t, json!({ "clips": [] })).unwrap_err();
        assert!(e.1.contains("list of JSON Patch operations"), "{}", e.1);
    }

    #[test]
    fn saved_timelines_leave_out_unset_fields() {
        let t = json!({ "clips": [{ "asset": "a_1", "fit": null }], "captions": null });
        assert_eq!(without_nulls(t), json!({ "clips": [{ "asset": "a_1" }] }));
    }
}
