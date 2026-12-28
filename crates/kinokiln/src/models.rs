//! Types shared by the daemon API, the MCP shim and the gallery (serialized as JSON).

use schemars::JsonSchema;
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
    /// Data results that are not files (a transcript).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Output assets (filled when reading).
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// How much is in each part of the library (what the gallery's navigation shows).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryCounts {
    pub all: i64,
    pub image: i64,
    pub video: i64,
    pub audio: i64,
    pub starred: i64,
    /// Live assets that something else in the library was made from, their other takes, and
    /// what a finished project leaves behind.
    pub ingredients: i64,
    /// Finished films: the newest render of each project, and edits outside projects.
    pub films: i64,
    pub trash: i64,
    pub tags: Vec<TagCount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: i64,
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
    /// The project this is a render of.
    pub project: Option<String>,
    /// The project this was made for, used in it or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece_of: Option<String>,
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
    /// Character ids to keep consistent: resolved to reference images (or a LoRA) and a
    /// line in the prompt naming who is who.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub characters: Vec<String>,
    /// The project (name or id) this is made for; a new name starts a draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Which agent's session asked, to tell what was made for a project it did not name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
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
    /// What the worker holds right now (measured; its estimate if macOS will not say).
    pub memory_gb: f64,
    /// The most it is expected to need while running a job.
    #[serde(default)]
    pub peak_gb: f64,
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
    /// The Mac is being kept from idling to sleep, because there are jobs.
    #[serde(default)]
    pub keeping_awake: bool,
    pub loaded: Vec<LoadedEngine>,
    /// What the loaded workers hold together.
    pub memory_used_gb: f64,
    /// What they may hold right now: what macOS has available beyond the reserve, up to
    /// `memory_limit_gb`.
    pub memory_budget_gb: f64,
    /// The configured ceiling (`memory_budget_gb` in config.toml).
    #[serde(default)]
    pub memory_limit_gb: f64,
    /// Kept available for macOS and other apps.
    #[serde(default)]
    pub memory_reserve_gb: f64,
    /// macOS's own readings: total, available, pressure, swap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<crate::sysmem::SystemMemory>,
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
    Job {
        job: Box<Job>,
    },
    Asset {
        asset: Box<Asset>,
    },
    /// A project's plan or details changed.
    Project {
        id: String,
    },
    /// Assets deleted for good (the Trash was emptied).
    Purged {
        ids: Vec<String>,
    },
}

/// A reusable character (person, mascot, product) kept consistent across generations.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Character {
    /// Short stable id used in requests and tags (`maya`, `leo-the-dog`).
    pub id: String,
    pub name: String,
    /// Appearance in a sentence or two; added to prompts that use the character.
    #[serde(default)]
    pub description: String,
    /// Reference images, best first. The first ones are used when a request can only take
    /// a few.
    #[serde(default)]
    pub refs: Vec<CharacterRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lora: Option<CharacterLora>,
    /// How the character sounds in speech_generate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<CharacterVoice>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub updated_at: f64,
}

/// A character's voice: exactly one of a preset voice, a description (a designed voice) or
/// a recorded sample (a cloned voice), plus an optional default delivery.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
pub struct CharacterVoice {
    /// Preset voice name (e.g. ryan, serena).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// A description to design the voice from ("a bright, friendly young woman").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A voice sample to clone: asset id (or, when saving, an absolute path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<String>,
    /// Exactly what the sample says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_text: Option<String>,
    /// Default delivery ("warm and upbeat").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CharacterRef {
    pub asset_id: String,
    /// What this reference shows: "face", "full body", "profile", "outfit".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CharacterLora {
    /// Hugging Face repo id or absolute path to a .safetensors file.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Word the LoRA was trained on; put into prompts that use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

/// Body of `POST /api/characters`: creates the character, or updates the fields given.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CharacterSave {
    /// Existing id to update; for a new character it is derived from `name` when omitted.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Replaces the reference list. Asset ids or absolute paths (imported).
    #[serde(default)]
    pub refs: Option<Vec<NewCharacterRef>>,
    /// Appended to the reference list.
    #[serde(default)]
    pub add_refs: Vec<NewCharacterRef>,
    /// Asset ids removed from the reference list.
    #[serde(default)]
    pub remove_refs: Vec<String>,
    /// Sets the LoRA; `{"path": ""}` removes it.
    #[serde(default)]
    pub lora: Option<CharacterLora>,
    /// Sets the voice; an empty object removes it.
    #[serde(default)]
    pub voice: Option<CharacterVoice>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub notes: Option<String>,
    /// true deletes the character (its images stay in the library).
    #[serde(default)]
    pub delete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewCharacterRef {
    /// Asset id or absolute path.
    pub asset: String,
    #[serde(default)]
    pub label: Option<String>,
}

/// A character with its reference images resolved, as the API returns it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharacterView {
    #[serde(flatten)]
    pub character: Character,
    /// The reference images, in order.
    pub ref_assets: Vec<Asset>,
    /// Images in the library generated with this character.
    pub images: usize,
}

/// A saved edit (a draft): the current `video_assemble` timeline and every render of it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    /// Short stable id (`coffee-ad`), also used in the `project:<id>` tag on renders.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// The current timeline, with asset ids resolved.
    pub timeline: Value,
    /// Title for renders (`<title> v<n>`); the name when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Every render, oldest first.
    #[serde(default)]
    pub versions: Vec<ProjectVersion>,
    /// What it will be, for the person to approve before it is made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<crate::plan::SavedPlan>,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectVersion {
    /// 1, 2, 3, ...
    pub n: u32,
    pub timeline: Value,
    /// The render job; its status and video are looked up from it.
    pub job_id: String,
    pub created_at: f64,
}

/// Change a project's name, notes, render title or plan, put an earlier version's timeline
/// back, or delete it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub revert_to: Option<u32>,
    #[serde(default)]
    pub delete: bool,
    /// The whole plan. Starts the project if there is none of that name.
    #[serde(default)]
    pub plan: Option<Value>,
    /// JSON Patch operations on the plan.
    #[serde(default)]
    pub plan_patch: Option<Value>,
    /// The person approved the plan.
    #[serde(default)]
    pub approve: Option<bool>,
    /// With `approve`: the `written_at` of the plan the person was looking at.
    #[serde(default)]
    pub seen: Option<f64>,
    /// Changes the person wants in the plan.
    #[serde(default)]
    pub ask: Option<String>,
}
