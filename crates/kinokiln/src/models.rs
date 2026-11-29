//! Types shared by the daemon API, the MCP shim and the gallery (serialized as JSON).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Queued,
    Loading,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    /// The daemon stopped while the job was running.
    Interrupted,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Loading => "loading",
            JobStatus::Running => "running",
            JobStatus::Succeeded => "succeeded",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
            JobStatus::Interrupted => "interrupted",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "queued" => JobStatus::Queued,
            "loading" => JobStatus::Loading,
            "running" => JobStatus::Running,
            "succeeded" => JobStatus::Succeeded,
            "failed" => JobStatus::Failed,
            "cancelled" => JobStatus::Cancelled,
            "interrupted" => JobStatus::Interrupted,
            _ => return None,
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobStatus::Succeeded
                | JobStatus::Failed
                | JobStatus::Cancelled
                | JobStatus::Interrupted
        )
    }
}

/// A reference to an input asset and the role it plays in a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputRef {
    pub asset_id: String,
    /// `init` (the image being edited/transformed), `reference`, `mask`, ...
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    /// `image.generate`, `image.edit`, `image.transform`, ...
    pub kind: String,
    pub engine: Option<String>,
    pub status: JobStatus,
    pub priority: i64,
    /// The request exactly as submitted.
    pub request: Value,
    /// Fully resolved parameters (defaults, style and seed applied): enough to reproduce.
    pub params: Value,
    pub inputs: Vec<InputRef>,
    pub progress: f64,
    pub stage: Option<String>,
    pub error: Option<String>,
    pub created_at: f64,
    pub started_at: Option<f64>,
    pub finished_at: Option<f64>,
    pub load_s: Option<f64>,
    pub run_s: Option<f64>,
    pub peak_memory_gb: Option<f64>,
    /// Output assets (filled when reading).
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    /// `image`, `video`, `audio`
    pub kind: String,
    pub path: String,
    pub thumb: Option<String>,
    pub preview: Option<String>,
    pub sha256: String,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_s: Option<f64>,
    pub job_id: Option<String>,
    /// `generated`, `imported`, `transformed`
    pub origin: String,
    pub prompt: Option<String>,
    pub seed: Option<i64>,
    pub engine: Option<String>,
    pub license: Option<String>,
    /// False if the engine, or any ancestor, forbids commercial use.
    pub commercial_ok: bool,
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub rating: Option<i64>,
    pub character_id: Option<String>,
    pub project: Option<String>,
    /// Engine-specific extras (steps, guidance, timings...).
    pub meta: Value,
    pub created_at: f64,
    pub deleted_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lineage {
    pub asset_id: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetDetail {
    #[serde(flatten)]
    pub asset: Asset,
    pub parents: Vec<Lineage>,
    pub children: Vec<Lineage>,
    /// Resolved parameters of the job that produced it, if any.
    pub job_params: Option<Value>,
}

/// Body of `POST /api/jobs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewJob {
    pub kind: String,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
    /// Asset ids or absolute paths, with roles. Paths are imported first.
    #[serde(default)]
    pub inputs: Vec<NewInput>,
    #[serde(default)]
    pub priority: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewInput {
    /// An asset id (`a_...`) or an absolute file path.
    pub asset: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedEngine {
    pub engine: String,
    pub pid: Option<u32>,
    pub memory_gb: f64,
    pub busy: bool,
    pub idle_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    pub home: String,
    pub gallery_url: String,
    pub uptime_s: f64,
    pub queued: usize,
    pub running: Option<String>,
    pub loaded: Vec<LoadedEngine>,
    pub memory_used_gb: f64,
    pub memory_budget_gb: f64,
    pub allow_noncommercial: bool,
    /// Where model downloads get a Hugging Face token from (never the token itself).
    pub hf_token: String,
}

/// Contents of `run/daemon.json`, how clients find the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub version: String,
    pub started_at: f64,
}

/// Server-sent event payloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Job { job: Box<Job> },
    Asset { asset: Box<Asset> },
}
