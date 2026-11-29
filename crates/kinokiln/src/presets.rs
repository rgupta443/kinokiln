//! Presets are data files: `presets/<kind>/<id>.toml` in the repo, overridable by the same
//! path under `~/Kinokiln/presets`. Kinds today: `style`. Later: `camera`, `workflow`.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::Paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Appended to the user's prompt.
    #[serde(default)]
    pub prompt_suffix: Option<String>,
    #[serde(default)]
    pub negative_prompt: Option<String>,
    /// Parameter overrides merged under the request's own parameters.
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
    /// Task names this preset applies to; empty means any.
    #[serde(default)]
    pub applies_to: Vec<String>,
    #[serde(skip_deserializing, default)]
    pub kind: String,
    #[serde(skip_deserializing, default)]
    pub source: String,
}

#[derive(Debug, Clone, Default)]
pub struct Presets {
    by_kind: BTreeMap<String, BTreeMap<String, Preset>>,
}

impl Presets {
    pub fn load(paths: &Paths) -> anyhow::Result<Self> {
        let mut presets = Self::default();
        presets.load_root(&paths.repo_presets(), "repo")?;
        presets.load_root(&paths.user_presets(), "user")?;
        Ok(presets)
    }

    fn load_root(&mut self, root: &Path, source: &str) -> anyhow::Result<()> {
        let Ok(kinds) = std::fs::read_dir(root) else {
            return Ok(());
        };
        for kind_dir in kinds.filter_map(Result::ok).map(|e| e.path()) {
            if !kind_dir.is_dir() {
                continue;
            }
            let kind = kind_dir.file_name().unwrap().to_string_lossy().to_string();
            for file in std::fs::read_dir(&kind_dir)?
                .filter_map(Result::ok)
                .map(|e| e.path())
            {
                if file.extension().is_none_or(|e| e != "toml") {
                    continue;
                }
                let text = std::fs::read_to_string(&file)?;
                let mut preset: Preset = toml::from_str(&text)
                    .with_context(|| format!("parsing preset {}", file.display()))?;
                preset.kind = kind.clone();
                preset.source = source.to_string();
                self.by_kind
                    .entry(kind.clone())
                    .or_default()
                    .insert(preset.id.clone(), preset);
            }
        }
        Ok(())
    }

    pub fn list(&self, kind: &str) -> Vec<&Preset> {
        self.by_kind
            .get(kind)
            .map(|m| m.values().collect())
            .unwrap_or_default()
    }

    pub fn kinds(&self) -> Vec<&str> {
        self.by_kind.keys().map(String::as_str).collect()
    }

    pub fn get(&self, kind: &str, id: &str) -> Option<&Preset> {
        self.by_kind.get(kind)?.get(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_styles_load_and_user_overrides_win() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path(), crate::paths::repo_root());
        let user = paths.user_presets().join("style");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            user.join("cinematic.toml"),
            "id = \"cinematic\"\nname = \"Mine\"\nprompt_suffix = \"custom\"\n",
        )
        .unwrap();
        let presets = Presets::load(&paths).unwrap();
        assert!(presets.list("style").len() >= 3);
        let c = presets.get("style", "cinematic").unwrap();
        assert_eq!(c.name, "Mine");
        assert_eq!(c.source, "user");
    }
}
