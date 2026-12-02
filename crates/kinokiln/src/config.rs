//! `~/Kinokiln/config.toml`. Every field has a default; the file is written on first run so
//! the user can see and edit the knobs.

use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Port the daemon listens on (127.0.0.1 only). 0 picks a free port.
    pub port: u16,
    /// Unified memory the daemon may hand to model workers, in GB. Workers are evicted
    /// least-recently-used first to stay under it.
    pub memory_budget_gb: f64,
    /// Idle workers exit after this many seconds, giving the memory back to macOS.
    pub idle_ttl_s: u64,
    /// Allow engines whose licence forbids commercial use. Their outputs are labelled.
    pub allow_noncommercial: bool,
    /// Grace period for a cancelled job to stop cooperatively before its worker is killed.
    pub cancel_grace_s: u64,
    /// `uv` executable used to set up the worker environment.
    pub uv: String,
    /// Font file (.ttf, .otf or .ttc) for captions and titles in assembled videos.
    /// Default: Avenir Next from macOS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: 7788,
            memory_budget_gb: 26.0,
            idle_ttl_s: 600,
            allow_noncommercial: false,
            cancel_grace_s: 3,
            uv: "uv".into(),
            font: None,
        }
    }
}

impl Config {
    /// Load the config, writing the defaults if the file does not exist.
    /// `KINOKILN_PORT` overrides the port (used by tests).
    pub fn load_or_init(path: &Path) -> anyhow::Result<Self> {
        let mut cfg = if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?
        } else {
            let cfg = Config::default();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, toml::to_string_pretty(&cfg)?)?;
            cfg
        };
        if let Some(port) = std::env::var("KINOKILN_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
        {
            cfg.port = port;
        }
        Ok(cfg)
    }
}
