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
    /// Ceiling on the unified memory model workers may hold, in GB. The budget in force
    /// is usually lower: what macOS has available, less `memory_reserve_gb`. Workers are
    /// unloaded least-recently-used first to stay under it.
    pub memory_budget_gb: f64,
    /// Memory to keep available for macOS and other apps, in GB: workers only use what
    /// is free beyond it.
    pub memory_reserve_gb: f64,
    /// Idle workers exit after this many seconds, giving the memory back to macOS.
    pub idle_ttl_s: u64,
    /// The idle time allowed while macOS is under memory pressure (it is compressing
    /// memory). At critical pressure idle workers exit at once.
    pub pressure_idle_ttl_s: u64,
    /// Cap on MLX's cache of freed GPU buffers in each worker, in GB. Uncapped, a job
    /// holds several GB of buffers it has finished with; at 4 GB Z-Image Turbo peaks 3 GB
    /// lower at the same speed. Smaller saves little more and costs time (0, no cache,
    /// is about 30% slower).
    pub mlx_cache_gb: f64,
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
    /// The browser that renders motion graphics (`video_motion`): the executable of
    /// Chrome, Chromium, Edge or Brave. Default: the first one found in /Applications.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chrome: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: 7788,
            memory_budget_gb: default_budget_gb(),
            memory_reserve_gb: 3.0,
            idle_ttl_s: 600,
            pressure_idle_ttl_s: 60,
            mlx_cache_gb: 4.0,
            allow_noncommercial: false,
            cancel_grace_s: 3,
            uv: "uv".into(),
            font: None,
            chrome: None,
        }
    }
}

/// About 70% of this Mac's unified memory (26 GB if macOS will not say): the rest is for
/// macOS, the apps that are always open and the workers' own overhead.
fn default_budget_gb() -> f64 {
    crate::sysmem::total_gb().map_or(26.0, |total| (total * 0.7).round())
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
