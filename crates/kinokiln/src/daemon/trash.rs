//! Emptying the Trash: deleting trashed assets for good, files and all.
//!
//! Only what is in the Trash can go, and anything a draft, a character or a waiting job
//! still uses is kept: deleting it would break that draft's next render, the character's
//! next image, or the job. Lineage does not hold an asset back; a result simply stops
//! listing a deleted piece under what it was made from.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use super::Shared;
use crate::models::{Event, JobStatus};

/// What a purge removed, or with `dry_run` what it would remove.
#[derive(Debug, Serialize)]
pub struct Purge {
    pub ids: Vec<String>,
    pub count: usize,
    /// Disk space the removed files took.
    pub bytes: u64,
    /// Trashed assets left alone because something still uses them.
    pub kept: Vec<Kept>,
    pub dry_run: bool,
}

#[derive(Debug, Serialize)]
pub struct Kept {
    pub id: String,
    /// "the draft Coffee ad", "the character Maya", ...
    pub used_by: String,
}

/// Delete what is in the Trash: all of it, or those of `ids` that are in it.
pub fn purge(shared: &Shared, ids: Option<&[String]>, dry_run: bool) -> anyhow::Result<Purge> {
    let wanted: Option<HashSet<&str>> = ids.map(|ids| ids.iter().map(String::as_str).collect());
    let used = in_use(shared)?;
    let (mut going, mut kept) = (Vec::new(), Vec::new());
    for asset in shared.store.trashed_assets()? {
        if wanted
            .as_ref()
            .is_some_and(|w| !w.contains(asset.id.as_str()))
        {
            continue;
        }
        match used.get(&asset.id) {
            Some(by) => kept.push(Kept {
                id: asset.id,
                used_by: by.clone(),
            }),
            None => going.push(asset),
        }
    }
    let ids: Vec<String> = going.iter().map(|a| a.id.clone()).collect();
    let bytes = if dry_run {
        going.iter().map(|a| shared.library.size_on_disk(a)).sum()
    } else {
        // Rows first: a file that cannot be removed is then only wasted space, never an
        // asset the library still lists without its media.
        shared.store.purge_assets(&ids)?;
        let bytes = going.iter().map(|a| shared.library.remove_files(a)).sum();
        if !ids.is_empty() {
            let _ = shared.events.send(Event::Purged { ids: ids.clone() });
        }
        bytes
    };
    Ok(Purge {
        count: ids.len(),
        ids,
        bytes,
        kept,
        dry_run,
    })
}

/// Assets something still depends on, each with what depends on it.
fn in_use(shared: &Shared) -> anyhow::Result<HashMap<String, String>> {
    let mut used = HashMap::new();
    let mut claim = |ids: HashSet<String>, by: &str| {
        for id in ids {
            used.entry(id).or_insert_with(|| by.to_string());
        }
    };
    for c in shared.store.list_characters()? {
        let mut ids: HashSet<String> = c.refs.iter().map(|r| r.asset_id.clone()).collect();
        ids.extend(c.voice.and_then(|v| v.sample));
        claim(ids, &format!("the character {}", c.name));
    }
    for p in shared.store.list_projects()? {
        let mut ids = HashSet::new();
        named_assets(&p.timeline, &mut ids);
        claim(ids, &format!("the draft {}", p.name));
    }
    for status in [JobStatus::Queued, JobStatus::Loading, JobStatus::Running] {
        for job in shared.store.list_jobs(Some(status), None, 1000)? {
            let mut ids: HashSet<String> = job.inputs.iter().map(|i| i.asset_id.clone()).collect();
            named_assets(&job.params, &mut ids);
            claim(ids, "a job that is waiting or running");
        }
    }
    Ok(used)
}

/// Every asset a timeline (or a job's parameters) names: `"asset": "a_..."` at any depth.
fn named_assets(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::Object(map) => {
            for (key, value) in map {
                match value {
                    Value::String(id) if key == "asset" => {
                        out.insert(id.clone());
                    }
                    _ => named_assets(value, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|i| named_assets(i, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_timeline_names_its_clips_and_audio() {
        let timeline = json!({
            "clips": [{ "asset": "a_1", "duration_s": 2 }, { "color": "black" }, { "asset": "a_2" }],
            "audio": [{ "asset": "a_3", "role": "voice" }],
            "texts": [{ "text": "asset" }],
        });
        let mut ids = HashSet::new();
        named_assets(&timeline, &mut ids);
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort();
        assert_eq!(ids, ["a_1", "a_2", "a_3"]);
    }
}
