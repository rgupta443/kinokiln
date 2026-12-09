//! Engine registry. Each engine is described by a declarative TOML manifest in
//! `engines/manifest/`, so the daemon can list engines, licences and memory needs without
//! starting Python. The `impl` field names the Python class the worker loads.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::Config;
use crate::paths::Paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeightRef {
    pub repo: String,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub size_gb: f64,
    #[serde(default)]
    pub gated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSpec {
    pub id: String,
    pub name: String,
    pub family: String,
    /// `image`, `video`, `audio`
    pub modality: String,
    /// `t2i`, `edit`, `upscale`, `remove_background`, `t2v`, `i2v`, `tts`, ...
    pub tasks: Vec<String>,
    /// `reference_image`, `lora`, `negative_prompt`, `mask`, ...
    #[serde(default)]
    pub features: Vec<String>,
    pub license: String,
    #[serde(default)]
    pub license_url: Option<String>,
    pub commercial_ok: bool,
    /// Conditions on commercial use (e.g. a revenue threshold), shown with the engine and
    /// copied onto every asset it makes.
    #[serde(default)]
    pub license_conditions: Option<String>,
    /// Estimated peak unified memory while generating, in GB.
    pub peak_memory_gb: f64,
    /// Higher wins when choosing a default engine for a task.
    #[serde(default)]
    pub priority: i64,
    /// Unload after this many idle seconds instead of the global `idle_ttl_s`: for
    /// engines that hold a lot of memory but reload in a couple of seconds.
    #[serde(default)]
    pub idle_ttl_s: Option<u64>,
    /// This engine's cap on MLX's buffer cache, in GB, instead of the global
    /// `mlx_cache_gb`: for engines that are measurably slower with a small cache.
    #[serde(default)]
    pub mlx_cache_gb: Option<f64>,
    /// Separate Python environment (`engines/envs/<env>`) for engines whose dependencies
    /// conflict with the shared one. `kinokiln_worker` is put on its PYTHONPATH.
    #[serde(default)]
    pub env: Option<String>,
    /// `module.path:ClassName` loaded by the Python worker.
    #[serde(rename = "impl")]
    pub implementation: String,
    #[serde(default)]
    pub weights: Vec<WeightRef>,
    /// Default parameters merged under the request's.
    #[serde(default)]
    pub defaults: serde_json::Map<String, Value>,
    #[serde(default)]
    pub limits: serde_json::Map<String, Value>,
    #[serde(default)]
    pub notes: Option<String>,
    /// Hidden from listings unless explicitly requested (test engines).
    #[serde(default)]
    pub hidden: bool,
    #[serde(skip)]
    pub manifest_path: PathBuf,
}

impl EngineSpec {
    pub fn supports(&self, task: &str) -> bool {
        self.tasks.iter().any(|t| t == task)
    }
    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
    pub fn download_gb(&self) -> f64 {
        self.weights.iter().map(|w| w.size_gb).sum()
    }
    pub fn limit_u32(&self, key: &str) -> Option<u32> {
        self.limits
            .get(key)
            .and_then(Value::as_u64)
            .map(|v| v as u32)
    }
}

/// What `engines_list` returns: the spec plus local state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineInfo {
    pub id: String,
    pub name: String,
    pub modality: String,
    pub tasks: Vec<String>,
    pub features: Vec<String>,
    pub license: String,
    pub license_url: Option<String>,
    pub commercial_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license_conditions: Option<String>,
    pub installed: bool,
    /// False if the licence is non-commercial and `allow_noncommercial` is off.
    pub allowed: bool,
    pub peak_memory_gb: f64,
    pub download_gb: f64,
    pub defaults: serde_json::Map<String, Value>,
    pub limits: serde_json::Map<String, Value>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Registry {
    specs: Vec<EngineSpec>,
}

impl Registry {
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let mut specs = Vec::new();
        if dir.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(dir)?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "toml"))
                .collect();
            entries.sort();
            for path in entries {
                let text = std::fs::read_to_string(&path)?;
                let mut spec: EngineSpec = toml::from_str(&text)
                    .with_context(|| format!("parsing engine manifest {}", path.display()))?;
                spec.manifest_path = path;
                specs.push(spec);
            }
        }
        Ok(Self { specs })
    }

    pub fn from_specs(specs: Vec<EngineSpec>) -> Self {
        Self { specs }
    }

    pub fn get(&self, id: &str) -> Option<&EngineSpec> {
        self.specs.iter().find(|s| s.id == id)
    }

    pub fn all(&self) -> &[EngineSpec] {
        &self.specs
    }

    pub fn is_installed(&self, spec: &EngineSpec, paths: &Paths) -> bool {
        spec.weights.is_empty()
            || paths
                .installed_markers()
                .join(format!("{}.json", spec.id))
                .exists()
    }

    pub fn is_allowed(&self, spec: &EngineSpec, cfg: &Config) -> bool {
        spec.commercial_ok || cfg.allow_noncommercial
    }

    pub fn info(&self, spec: &EngineSpec, paths: &Paths, cfg: &Config) -> EngineInfo {
        EngineInfo {
            id: spec.id.clone(),
            name: spec.name.clone(),
            modality: spec.modality.clone(),
            tasks: spec.tasks.clone(),
            features: spec.features.clone(),
            license: spec.license.clone(),
            license_url: spec.license_url.clone(),
            commercial_ok: spec.commercial_ok,
            license_conditions: spec.license_conditions.clone(),
            installed: self.is_installed(spec, paths),
            allowed: self.is_allowed(spec, cfg),
            peak_memory_gb: spec.peak_memory_gb,
            download_gb: spec.download_gb(),
            defaults: spec.defaults.clone(),
            limits: spec.limits.clone(),
            notes: spec.notes.clone(),
        }
    }

    /// The best installed, allowed engine for a task. Hidden test engines only win when
    /// nothing else is available.
    pub fn default_for(
        &self,
        task: &str,
        feature: Option<&str>,
        paths: &Paths,
        cfg: &Config,
    ) -> Option<&EngineSpec> {
        self.specs
            .iter()
            .filter(|s| {
                s.supports(task)
                    && feature.is_none_or(|f| s.has_feature(f))
                    && self.is_installed(s, paths)
                    && self.is_allowed(s, cfg)
            })
            .max_by_key(|s| (!s.hidden, s.priority))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn spec(id: &str, tasks: &[&str], commercial_ok: bool, priority: i64) -> EngineSpec {
        EngineSpec {
            id: id.into(),
            name: id.into(),
            family: "test".into(),
            modality: "image".into(),
            tasks: tasks.iter().map(|t| t.to_string()).collect(),
            features: vec![],
            license: "MIT".into(),
            license_url: None,
            commercial_ok,
            license_conditions: None,
            peak_memory_gb: 1.0,
            priority,
            idle_ttl_s: None,
            mlx_cache_gb: None,
            env: None,
            implementation: "x:Y".into(),
            weights: vec![],
            defaults: Default::default(),
            limits: Default::default(),
            notes: None,
            hidden: false,
            manifest_path: PathBuf::new(),
        }
    }

    #[test]
    fn default_respects_task_licence_and_priority() {
        let paths = Paths::new("/nonexistent", "/nonexistent");
        let mut cfg = Config::default();
        let mut refs = spec("refs", &["t2i"], true, 0);
        refs.features = vec!["reference_image".into()];
        let reg = Registry::from_specs(vec![
            spec("low", &["t2i"], true, 1),
            spec("high-nc", &["t2i"], false, 10),
            spec("editor", &["edit"], true, 5),
            refs,
        ]);
        assert_eq!(
            reg.default_for("t2i", None, &paths, &cfg).unwrap().id,
            "low"
        );
        assert_eq!(
            reg.default_for("t2i", Some("reference_image"), &paths, &cfg)
                .unwrap()
                .id,
            "refs"
        );
        cfg.allow_noncommercial = true;
        assert_eq!(
            reg.default_for("t2i", None, &paths, &cfg).unwrap().id,
            "high-nc"
        );
        assert_eq!(
            reg.default_for("edit", None, &paths, &cfg).unwrap().id,
            "editor"
        );
        assert!(reg.default_for("t2v", None, &paths, &cfg).is_none());
    }

    #[test]
    fn shipped_manifests_parse() {
        let dir = crate::paths::repo_root().join("engines/manifest");
        let reg = Registry::load(&dir).unwrap();
        assert!(reg.get("fake").is_some(), "fake engine manifest missing");
        for s in reg.all() {
            assert!(!s.tasks.is_empty(), "{} has no tasks", s.id);
            assert!(
                s.implementation.contains(':'),
                "{} impl must be module:Class",
                s.id
            );
        }
    }
}
