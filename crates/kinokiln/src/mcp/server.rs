use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, Implementation, ProgressNotificationParam, RequestMetaObject,
    ServerCapabilities, ServerConfig,
};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, Peer, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use super::render;
use crate::client::{ClientError, DaemonClient};
use crate::models::{AssetDetail, Job, NewInput, NewJob};
use crate::paths::Paths;
use crate::util::truncate;

const INSTRUCTIONS: &str = "\
Kinokiln is a local generative media studio running on this Mac's GPU (Apple Silicon, MLX): \
images, consistent characters, video clips (including talking clips: a portrait plus a voice \
line as `soundtrack`, lips in sync), lip-syncing existing video to new audio \
(video_lipsync), speech, music, transcription, motion graphics rendered from an HTML \
scene you write (video_motion: product demos, launch films, animated titles and UI, with \
sharp text; load the kinokiln-motion skill first) and assembling \
finished videos (video_assemble: clips, voice-over, music, captions, titles; pass `project` \
to keep an edit as a draft and revise it later with `patch`, see projects_list). \
For anything made from several pieces (a film, an ad, a reel), choose a short project name \
first and pass it as `project` on every call, from the first still or voice line to \
video_assemble: the user follows the draft in the gallery, and the pieces are put away once \
the film is done. Leave it out for a one-off. \
Before making such a film, plan it: research, write the script shot by shot, save it with \
project_update(id=<name>, plan={...}), make a sample picture of each character and of the look, \
show the person the plan and wait for their yes. Then record it with approve=true and make \
everything through to the finished film without asking again. They may also approve or edit the \
plan in the gallery: read it again with projects_list(id=...) before you start. When \
the person gives a reel or video to learn from, start with video_study. Single \
pictures, clips and sounds, and editing what already exists, need no plan. \
Generation runs as queued jobs in a local daemon, one at a time. \
Generate tools wait up to `wait_s` seconds (default 50) and return the finished assets with \
small previews; if a job is still running they return its job id, and jobs_wait continues \
waiting. Jobs keep running if this session ends or a call is cut off: if a call times out, find \
the job with jobs_list instead of submitting it again, and use shorter waits. \
Anything that takes a file (image, audio, video) accepts an asset id (a_...) or an absolute \
file path. You cannot hear audio: check speech with audio_transcribe. \
Every result includes file paths and a gallery URL the user can open. \
Engines differ in licence: check commercial_ok before suggesting outputs for commercial use.";

/// Under 60 s, where Codex and others give up on a tool call unless told otherwise.
const DEFAULT_WAIT_S: u64 = 50;
const MAX_WAIT_S: u64 = 600;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LoraArg {
    /// Hugging Face repo id or absolute path to a .safetensors LoRA.
    pub path: String,
    /// Strength, typically 0.5-1.0.
    #[serde(default)]
    pub scale: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImageGenerateArgs {
    /// What to generate. Be concrete: subject, setting, composition, lighting, lens, mood.
    pub prompt: String,
    /// Engine id from engines_list. Omit to use the best installed engine for the task.
    pub engine: Option<String>,
    /// Aspect ratio: 1:1, 16:9, 9:16, 4:3, 3:4, 3:2, 2:3, 4:5, 5:4 or 21:9 (~1 megapixel).
    /// Takes precedence over width/height.
    pub aspect: Option<String>,
    /// Width in pixels (rounded down to the engine's multiple, usually 16).
    pub width: Option<u32>,
    /// Height in pixels.
    pub height: Option<u32>,
    /// Number of images, 1-4. With a seed, image i uses seed+i.
    pub n: Option<u32>,
    /// Seed for reproducibility. Omit for random.
    pub seed: Option<i64>,
    /// Style preset id from presets_list (kind "style").
    pub style: Option<String>,
    /// Shot size or camera angle preset id from presets_list kind "angle" (e.g. low-angle,
    /// over-the-shoulder, close-up).
    pub angle: Option<String>,
    /// Things to avoid (only for engines with the negative_prompt feature).
    pub negative_prompt: Option<String>,
    /// Reference images (asset ids or absolute paths) for engines with the reference_image
    /// feature: a character, product, outfit or location to keep consistent.
    pub references: Option<Vec<String>>,
    /// LoRA adapters to apply (engines with the lora feature).
    pub loras: Option<Vec<LoraArg>>,
    /// Saved character ids (characters_list) to keep consistent. Mention them by name in the
    /// prompt ("Maya pours coffee"); their reference images and descriptions are added for you.
    pub characters: Option<Vec<String>>,
    /// Denoising steps; omit for the engine default.
    pub steps: Option<u32>,
    /// Extra engine-specific parameters (see the engine's defaults in engines_list).
    pub params: Option<Map<String, Value>>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait for the result (default 50, max 600). 0 returns job ids immediately.
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImageEditArgs {
    /// The image to edit: asset id or absolute path.
    pub image: String,
    /// What to change, as an instruction ("make it night", "replace the mug with a red one").
    pub instruction: String,
    /// Extra reference images (asset ids or paths), e.g. a product or face to insert.
    pub references: Option<Vec<String>>,
    /// Saved character ids to bring into the image ("put Maya on the bench").
    pub characters: Option<Vec<String>>,
    pub engine: Option<String>,
    pub seed: Option<i64>,
    pub steps: Option<u32>,
    pub params: Option<Map<String, Value>>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait for the result (default 50, max 600).
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VideoAssembleArgs {
    /// What to put together: `clips` (videos, images or colour cards, in order) plus
    /// optional `audio`, `captions` and `texts`. With a saved `project` it may be left out
    /// (render the saved timeline, or `patch` it).
    pub timeline: Option<crate::edit::Timeline>,
    /// Save this edit as a draft under this name (or the id of a saved one), so it can be
    /// revised later with `patch` instead of the whole timeline. Each render becomes a new
    /// version; a full `timeline` replaces the saved one.
    pub project: Option<String>,
    /// Changes to the project's saved timeline as JSON Patch (RFC 6902) operations, e.g.
    /// [{"op": "replace", "path": "/clips/2/asset", "value": "a_..."},
    ///  {"op": "add", "path": "/texts/-", "value": {"text": "Shop now", "start_s": 9}},
    ///  {"op": "remove", "path": "/audio/1"}]. Paths count from 0; use "add" to set a field
    /// that is not in the saved timeline yet (projects_list shows it).
    pub patch: Option<Vec<Value>>,
    /// A title for the finished video in the library (with a project, the renders are
    /// titled "<title> v<n>").
    pub title: Option<String>,
    /// Seconds to wait for the render (default 50, max 600).
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VideoStudyArgs {
    /// A link to the video's page, an asset id, or the absolute path of a video file. Call
    /// again with the same one to go on waiting or to see the result again.
    pub video: String,
    /// Seconds to wait (default 50); 0 returns at once with the job's id.
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VideoMotionArgs {
    /// Absolute path of the scene: an HTML page that declares a film with
    /// `K.film(duration_ms, setup)` and draws any moment of it from the time alone. Its
    /// CSS, fonts, images and scripts are read from where the page points (keep them in
    /// its folder).
    pub scene: String,
    /// Instead of rendering, return stills of the scene at these times (seconds, up to 9)
    /// as one sheet, in about two seconds: the way to check layout, type and timing
    /// while writing a scene. Nothing is added to the library.
    pub stills_at: Option<Vec<f64>>,
    /// Render only from here, in seconds (default 0): to watch one part in motion.
    pub from_s: Option<f64>,
    /// Render only up to here, in seconds (default the film's end).
    pub to_s: Option<f64>,
    /// A quick look at the motion: half size, no motion blur, about six times faster. The
    /// final render leaves it off.
    pub draft: Option<bool>,
    /// The page's width in CSS pixels, which the scene is laid out for (default 1920).
    pub width: Option<u32>,
    /// The page's height in CSS pixels (default 1080; 1080 x 1920 for a vertical film).
    pub height: Option<u32>,
    /// Output pixels per CSS pixel (default 1): 2 renders a 1920 x 1080 scene in 4K.
    pub scale: Option<f64>,
    /// Frames per second (default 30).
    pub fps: Option<f64>,
    /// How much of each frame's time the shutter is open, 0-1 (default 0.6): moving
    /// things smear along their path as they do on film. 0 turns it off and renders four
    /// to five times faster.
    pub motion_blur: Option<f64>,
    /// A title for the video in the library.
    pub title: Option<String>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait for the render (default 50, max 600). A minute of film takes a
    /// few minutes: expect a job id back and follow with jobs_wait.
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VideoGenerateArgs {
    /// What happens in the shot, in order: subject and action, setting, how the camera
    /// moves, lighting and mood. With a start image, describe the motion rather than
    /// re-describing the image.
    pub prompt: String,
    /// Start frame to animate (asset id or absolute path). A video starts from its last
    /// frame, to continue that shot. Omit for text-to-video.
    pub image: Option<String>,
    pub engine: Option<String>,
    /// Aspect ratio such as 16:9, 9:16, 1:1, 4:5. Default: the start image's shape, else 16:9.
    pub aspect: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Clip length in seconds (default from the engine, usually 5). Snapped to the frame
    /// counts the engine accepts.
    pub duration_s: Option<f64>,
    /// Frames per second (default from the engine, usually 24).
    pub fps: Option<f64>,
    /// Camera move preset id from presets_list kind "camera" (e.g. dolly-in, orbit-left).
    pub camera: Option<String>,
    /// Generate a synchronized soundtrack (engines with the audio feature).
    pub audio: Option<bool>,
    /// Make the clip to this audio (asset id or path; audio, or a video's sound): a person
    /// in the shot says the words with matching lips (a talking head from a portrait plus a
    /// voice line), or moves to music. The clip takes the audio's length (up to about 8 s)
    /// and keeps it as its sound. Use a dry voice; add music later in video_assemble.
    pub soundtrack: Option<String>,
    /// Where to start in the soundtrack, in seconds (default 0). To continue a longer
    /// voice-over in the next clip, pass the previous result's `soundtrack_out_s`.
    pub soundtrack_in_s: Option<f64>,
    pub seed: Option<i64>,
    pub steps: Option<u32>,
    pub negative_prompt: Option<String>,
    pub params: Option<Map<String, Value>>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait (default 50, max 600). Clips take minutes: expect job ids back and
    /// follow with jobs_wait.
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SpeechGenerateArgs {
    /// What to say, written as it should be spoken (spell out numbers and abbreviations
    /// that could be misread). Line breaks split it into separately spoken parts.
    pub text: String,
    /// Preset voice (engines_list shows them; qwen3-tts: ryan, aiden, vivian, serena,
    /// uncle_fu, dylan, eric, ono_anna, sohee). Default ryan.
    pub voice: Option<String>,
    /// Describe a new voice instead of a preset ("a warm, slightly husky woman in her 40s,
    /// calm and reassuring").
    pub voice_description: Option<String>,
    /// Clone the voice in this recording (asset id or absolute path; audio or video, 5-15 s
    /// of clean speech). Only use recordings of the user or of someone who agreed to it.
    pub voice_sample: Option<String>,
    /// Exactly what the voice sample says; makes cloning much more faithful.
    pub voice_sample_text: Option<String>,
    /// Delivery: emotion, pace, tone ("excited and fast", "whispering", "newsreader").
    pub delivery: Option<String>,
    /// A saved character (characters_list) whose saved voice to use.
    pub character: Option<String>,
    /// auto (default), english, chinese, german, italian, portuguese, spanish, japanese,
    /// korean, french or russian.
    pub language: Option<String>,
    pub engine: Option<String>,
    pub seed: Option<i64>,
    pub params: Option<Map<String, Value>>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait (default 50, max 600).
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MusicGenerateArgs {
    /// Style description: genre, mood, instruments, tempo feel, vocal type, production
    /// ("warm lo-fi hip hop, dusty drums, mellow Rhodes, vinyl crackle").
    pub prompt: String,
    /// Song lyrics with section tags on their own lines ([verse], [chorus], [bridge],
    /// [outro]). Omit for an instrumental.
    pub lyrics: Option<String>,
    /// Length in seconds (default 30; 10-240).
    pub duration_s: Option<f64>,
    /// "exact": exactly duration_s, fading out at the end (default for instrumentals).
    /// "natural": the piece's own ending, often a few seconds shorter (default for songs,
    /// so they do not stop mid-line).
    pub fit: Option<String>,
    /// Tempo in beats per minute (30-300). Omit to let the model choose.
    pub bpm: Option<u32>,
    /// Key and scale, e.g. "C major", "F# minor".
    pub key: Option<String>,
    /// Language of the lyrics, e.g. en, es, ja (default: detected).
    pub vocal_language: Option<String>,
    pub engine: Option<String>,
    pub seed: Option<i64>,
    pub steps: Option<u32>,
    pub params: Option<Map<String, Value>>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait (default 50, max 600).
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AudioTranscribeArgs {
    /// Audio or video file: asset id or absolute path.
    pub audio: String,
    /// Language hint such as en, es, fr (default: detected).
    pub language: Option<String>,
    pub engine: Option<String>,
    /// Include per-word timings in the result (default false; always stored on the job).
    pub words: Option<bool>,
    /// Seconds to wait (default 50, max 600).
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VideoLipsyncArgs {
    /// The video of the person who should speak (asset id or absolute path): one clearly
    /// visible face, mostly toward the camera.
    pub video: String,
    /// What they should say (asset id or path; audio, or a video's sound). A dry voice
    /// works best; add music afterwards in video_assemble.
    pub audio: String,
    /// Where to start in the audio, in seconds (default 0).
    pub audio_in_s: Option<f64>,
    /// Where to stop in the audio, in seconds (default its end). The result is this long.
    pub audio_out_s: Option<f64>,
    pub engine: Option<String>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    /// Seconds to wait (default 50, max 600).
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransformOp {
    /// Cut out a rectangle (x, y, width, height). Instant.
    Crop,
    /// Resize to width and/or height, or by scale. Instant, no AI.
    Resize,
    /// AI upscale (SeedVR2). Output is capped at about 4.2 MP (e.g. 2048x2048); a larger
    /// scale is reduced and the result meta says so.
    Upscale,
    /// Cut the subject out onto transparency (needs an engine with remove_background).
    RemoveBackground,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImageTransformArgs {
    /// Asset id or absolute path.
    pub image: String,
    pub op: TransformOp,
    pub x: Option<u32>,
    pub y: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Resize/upscale factor, e.g. 2.0.
    pub scale: Option<f64>,
    pub engine: Option<String>,
    pub params: Option<Map<String, Value>>,
    /// The film or other larger work this is for: a short name, the same for every piece. The
    /// first use starts a draft that collects them. Omit for a one-off.
    pub project: Option<String>,
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct JobsWaitArgs {
    pub job_ids: Vec<String>,
    /// Seconds to wait (default 50, max 600).
    pub timeout_s: Option<u64>,
    /// Include image previews of finished assets (default true).
    pub previews: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct JobsListArgs {
    /// queued, loading, running, succeeded, failed, cancelled or interrupted.
    pub status: Option<String>,
    /// Default 20.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct JobsCancelArgs {
    pub job_ids: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnginesListArgs {
    /// image, video or audio.
    pub modality: Option<String>,
    /// e.g. t2i, edit, upscale, remove_background.
    pub task: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsSearchArgs {
    /// Matches prompt, title, tags or an exact asset id.
    pub query: Option<String>,
    /// image, video or audio.
    pub kind: Option<String>,
    pub tag: Option<String>,
    /// Default 20.
    pub limit: Option<usize>,
    /// Include small thumbnails of the first results (default false).
    pub thumbnails: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsGetArgs {
    pub asset_id: String,
    /// Include a preview image (default true).
    pub preview: Option<bool>,
    /// For a video: show the frames at these times (seconds, up to 8) instead of the
    /// contact sheet, e.g. to check a cut, a transition or a caption.
    pub frames_at: Option<Vec<f64>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsImportArgs {
    /// Absolute path of an image, video or audio file. The file is copied into the library.
    pub path: String,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsUpdateArgs {
    pub asset_id: String,
    pub title: Option<String>,
    /// Replaces the tag list.
    pub tags: Option<Vec<String>>,
    /// 0-5.
    pub rating: Option<i64>,
    /// true moves the asset to the Trash (its file stays; only the user can empty the
    /// Trash, in the gallery); false puts it back.
    pub delete: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnginesPullArgs {
    /// Engine id from engines_list.
    pub engine: String,
    /// Seconds to wait (default 5). Downloads usually take minutes; follow with jobs_wait.
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectsListArgs {
    /// One project in full: its saved timeline and every version. Omit to list them all.
    pub id: Option<String>,
    /// Include the latest render's contact sheet (one project only; default true).
    pub preview: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectUpdateArgs {
    /// Project id or name.
    pub id: String,
    pub name: Option<String>,
    /// Notes for later (what was asked for, what is left to do); "" clears them.
    pub notes: Option<String>,
    /// Title for its renders ("<title> v<n>"); "" goes back to the name.
    pub title: Option<String>,
    /// Make this version's timeline the current one again (render it with
    /// video_assemble(project=...)).
    pub revert_to: Option<u32>,
    /// true deletes the project (its renders stay in the library).
    pub delete: Option<bool>,
    /// The film's plan, whole: written after the research and before anything is made, for the
    /// person to approve. A new project name starts the project. Changing what it says later
    /// (not its sample pictures) asks for approval again.
    pub plan: Option<crate::plan::Plan>,
    /// Changes to the saved plan as JSON Patch operations, e.g.
    /// [{"op":"replace","path":"/shots/2/says","value":"Not today."}].
    pub plan_patch: Option<Vec<serde_json::Map<String, Value>>>,
    /// true: the person has read this plan and said yes to it. Only ever after their own words
    /// ("approve", "go ahead"), never on your own judgement.
    pub approve: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CharactersListArgs {
    /// One character in full (all reference previews). Omit to list them all.
    pub id: Option<String>,
    /// Include reference image previews (default true).
    pub previews: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema, serde::Serialize)]
pub struct CharacterRefArg {
    /// Asset id or absolute path of a reference image.
    pub image: String,
    /// What it shows: "face", "full body", "profile", "outfit".
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema, serde::Serialize)]
pub struct CharacterLoraArg {
    /// Hugging Face repo id or absolute .safetensors path; "" removes the LoRA.
    pub path: String,
    pub scale: Option<f64>,
    /// The word the LoRA was trained on.
    pub trigger: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CharacterSaveArgs {
    /// Id of the character to update. For a new character omit it (derived from name) or
    /// give a short lowercase id like "maya".
    pub id: Option<String>,
    /// Display name, also used in prompts ("Maya").
    pub name: Option<String>,
    /// Appearance only, one or two sentences (age, build, face, hair, signature clothing).
    /// It is added to every prompt that uses the character.
    pub description: Option<String>,
    /// Replace the reference images (best first: a clear face, then full body).
    pub refs: Option<Vec<CharacterRefArg>>,
    /// Append reference images.
    pub add_refs: Option<Vec<CharacterRefArg>>,
    /// Asset ids to drop from the references.
    pub remove_refs: Option<Vec<String>>,
    pub lora: Option<CharacterLoraArg>,
    /// The character's voice for speech_generate: one of preset, description or sample
    /// (asset id or absolute path of a 5-15 s recording, with sample_text), plus an
    /// optional default delivery. An empty object removes it.
    pub voice: Option<crate::models::CharacterVoice>,
    pub tags: Option<Vec<String>>,
    pub notes: Option<String>,
    /// true deletes the character (images made with it stay in the library).
    pub delete: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PresetsListArgs {
    /// Preset kind: "style" (default), "angle" or "camera".
    pub kind: Option<String>,
    /// Return one preset in full.
    pub id: Option<String>,
}

pub struct KinokilnMcp {
    paths: Paths,
    autostart: bool,
    /// Sent with every job, so that the pieces of a film can be told from other work.
    session: String,
    client: Mutex<Option<DaemonClient>>,
    #[allow(dead_code, reason = "used by the tool_handler macro")]
    tool_router: ToolRouter<Self>,
}

type ToolResult = Result<CallToolResult, ErrorData>;

impl KinokilnMcp {
    pub fn new(paths: Paths, autostart: bool) -> Self {
        Self {
            paths,
            autostart,
            session: crate::util::new_session_id(),
            client: Mutex::new(None),
            tool_router: Self::tool_router(),
        }
    }

    async fn client(&self) -> Result<DaemonClient, CallToolResult> {
        let mut guard = self.client.lock().await;
        if let Some(c) = guard.as_ref() {
            return Ok(c.clone());
        }
        match DaemonClient::connect(&self.paths, self.autostart).await {
            Ok(c) => {
                *guard = Some(c.clone());
                Ok(c)
            }
            Err(e) => Err(render::error(format!("{e:#}"))),
        }
    }

    /// One daemon call, reconnecting once if the daemon went away or no longer accepts our
    /// token: either way it may have restarted, and a new daemon has a new token (and
    /// often the same port, so it still answers).
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, CallToolResult> {
        for attempt in 0..2 {
            let c = self.client().await?;
            let res = match method {
                "GET" => c.get_value(path).await,
                "POST" => c.post_value(path, body.unwrap_or(&json!({}))).await,
                "PATCH" => c.patch_value(path, body.unwrap_or(&json!({}))).await,
                _ => unreachable!(),
            };
            match res {
                Ok(v) => return Ok(v),
                Err(ClientError::Unreachable(_) | ClientError::Api { status: 401, .. })
                    if attempt == 0 =>
                {
                    *self.client.lock().await = None;
                }
                Err(e) => return Err(render::error(e.to_string())),
            }
        }
        unreachable!()
    }

    async fn submit(&self, job: &NewJob) -> Result<String, CallToolResult> {
        let mut body = serde_json::to_value(job).expect("serializable");
        body["session"] = json!(self.session);
        let v = self.call("POST", "/api/jobs", Some(&body)).await?;
        v["job"]["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| render::error("the daemon returned no job id"))
    }

    async fn fetch_jobs(&self, ids: &[String]) -> Result<Vec<Job>, CallToolResult> {
        let v = self
            .call("GET", &format!("/api/jobs?ids={}", ids.join(",")), None)
            .await?;
        serde_json::from_value(v["jobs"].clone())
            .map_err(|e| render::error(format!("bad job list: {e}")))
    }

    /// Poll until every job is finished or the wait runs out, sending MCP progress
    /// notifications so the client can show progress (and knows we are alive).
    async fn wait_jobs(
        &self,
        ids: &[String],
        wait_s: u64,
        meta: &RequestMetaObject,
        peer: &Peer<RoleServer>,
        previews: bool,
    ) -> ToolResult {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_s.min(MAX_WAIT_S));
        let token = meta.get_progress_token();
        let mut last_sent = -1.0;
        let jobs = loop {
            let jobs = match self.fetch_jobs(ids).await {
                Ok(j) => j,
                Err(r) => return Ok(r),
            };
            if jobs.iter().all(|j| j.status.is_terminal())
                || tokio::time::Instant::now() >= deadline
            {
                break jobs;
            }
            if let Some(token) = &token {
                let done: f64 = jobs
                    .iter()
                    .map(|j| {
                        if j.status.is_terminal() {
                            1.0
                        } else {
                            j.progress
                        }
                    })
                    .sum();
                let pct = (done / jobs.len().max(1) as f64 * 100.0).floor();
                if pct > last_sent {
                    last_sent = pct;
                    let msg = jobs
                        .iter()
                        .find(|j| !j.status.is_terminal())
                        .map(|j| {
                            format!(
                                "{}: {}",
                                j.status.as_str(),
                                j.stage.clone().unwrap_or_default()
                            )
                        })
                        .unwrap_or_default();
                    let _ = peer
                        .notify_progress(
                            ProgressNotificationParam::new(token.clone(), pct)
                                .with_total(100.0)
                                .with_message(msg),
                        )
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        };
        let c = match self.client().await {
            Ok(c) => c,
            Err(r) => return Ok(r),
        };
        Ok(render::jobs_result(
            &jobs,
            &c.base(),
            &c.gallery_url(),
            previews,
        ))
    }
}

fn wait_of(w: Option<u64>) -> u64 {
    w.unwrap_or(DEFAULT_WAIT_S).min(MAX_WAIT_S)
}

fn put<T: serde::Serialize>(m: &mut Map<String, Value>, k: &str, v: Option<T>) {
    if let Some(v) = v {
        m.insert(k.into(), json!(v));
    }
}

macro_rules! try_tool {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return Ok(r),
        }
    };
}

#[tool_router]
impl KinokilnMcp {
    #[tool(
        description = "Daemon status: queue, loaded engines, memory use vs budget, this Mac's \
        available memory and memory pressure, gallery URL."
    )]
    async fn status(&self) -> ToolResult {
        let v = try_tool!(self.call("GET", "/api/status", None).await);
        Ok(render::text(&v))
    }

    #[tool(
        description = "List generation engines with their tasks, features, licence \
        (commercial_ok), whether they are installed, memory needs and default parameters."
    )]
    async fn engines_list(&self, Parameters(a): Parameters<EnginesListArgs>) -> ToolResult {
        let mut q = vec![];
        if let Some(m) = a.modality {
            q.push(format!("modality={m}"));
        }
        if let Some(t) = a.task {
            q.push(format!("task={t}"));
        }
        let v = try_tool!(
            self.call("GET", &format!("/api/engines?{}", q.join("&")), None)
                .await
        );
        Ok(render::text(&v))
    }

    #[tool(
        description = "Download and install an engine's weights (often 5-35 GB, so this \
        can take a long time). Runs as a job with download progress; returns after wait_s \
        (default 5) with the job id to follow with jobs_wait. Ask the user before pulling \
        large engines."
    )]
    async fn engines_pull(
        &self,
        Parameters(a): Parameters<EnginesPullArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let job = NewJob {
            kind: "engine.pull".into(),
            engine: Some(a.engine),
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(
            &[id],
            a.wait_s.unwrap_or(5).min(MAX_WAIT_S),
            &meta,
            &peer,
            false,
        )
        .await
    }

    #[tool(
        description = "Generate images from a text prompt (optionally guided by reference \
        images, a style preset or LoRAs). Waits up to wait_s seconds and returns the images with \
        previews, or job ids to pass to jobs_wait."
    )]
    async fn image_generate(
        &self,
        Parameters(a): Parameters<ImageGenerateArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = a.params.unwrap_or_default();
        params.insert("prompt".into(), json!(a.prompt));
        put(&mut params, "aspect", a.aspect);
        put(&mut params, "width", a.width);
        put(&mut params, "height", a.height);
        put(&mut params, "style", a.style);
        put(&mut params, "angle", a.angle);
        put(&mut params, "negative_prompt", a.negative_prompt);
        put(&mut params, "steps", a.steps);
        if let Some(loras) = a.loras {
            let l: Vec<Value> = loras
                .iter()
                .map(|l| json!({"path": l.path, "scale": l.scale.unwrap_or(1.0)}))
                .collect();
            params.insert("loras".into(), json!(l));
        }
        let inputs: Vec<NewInput> = a
            .references
            .unwrap_or_default()
            .into_iter()
            .map(|r| NewInput {
                asset: r,
                role: "reference".into(),
            })
            .collect();
        let n = a.n.unwrap_or(1).clamp(1, 4);
        let mut ids = Vec::new();
        for i in 0..n {
            let mut p = params.clone();
            put(&mut p, "seed", a.seed.map(|s| s + i as i64));
            let job = NewJob {
                kind: "image.generate".into(),
                project: a.project.clone(),
                engine: a.engine.clone(),
                params: p,
                inputs: inputs.clone(),
                priority: 0,
                characters: a.characters.clone().unwrap_or_default(),
                ..Default::default()
            };
            ids.push(try_tool!(self.submit(&job).await));
        }
        self.wait_jobs(&ids, wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Edit an existing image with a natural-language instruction, \
        optionally using extra reference images. Returns the edited image linked to the original."
    )]
    async fn image_edit(
        &self,
        Parameters(a): Parameters<ImageEditArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = a.params.unwrap_or_default();
        params.insert("instruction".into(), json!(a.instruction));
        put(&mut params, "seed", a.seed);
        put(&mut params, "steps", a.steps);
        let mut inputs = vec![NewInput {
            asset: a.image,
            role: "init".into(),
        }];
        inputs.extend(
            a.references
                .unwrap_or_default()
                .into_iter()
                .map(|r| NewInput {
                    asset: r,
                    role: "reference".into(),
                }),
        );
        let job = NewJob {
            kind: "image.edit".into(),
            project: a.project,
            engine: a.engine,
            params,
            inputs,
            priority: 0,
            characters: a.characters.unwrap_or_default(),
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Generate a video clip from a text prompt, or animate a start image; \
        with a soundtrack (a voice line), the person in the shot says it with matching lips. \
        Runs on the local GPU and takes minutes; returns the clip with a contact-sheet preview \
        (4 frames across the clip) or job ids to follow with jobs_wait."
    )]
    async fn video_generate(
        &self,
        Parameters(a): Parameters<VideoGenerateArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = a.params.unwrap_or_default();
        params.insert("prompt".into(), json!(a.prompt));
        put(&mut params, "aspect", a.aspect);
        put(&mut params, "width", a.width);
        put(&mut params, "height", a.height);
        put(&mut params, "duration_s", a.duration_s);
        put(&mut params, "fps", a.fps);
        put(&mut params, "camera", a.camera);
        put(&mut params, "audio", a.audio);
        put(&mut params, "soundtrack_in_s", a.soundtrack_in_s);
        put(&mut params, "seed", a.seed);
        put(&mut params, "steps", a.steps);
        put(&mut params, "negative_prompt", a.negative_prompt);
        let mut inputs = Vec::new();
        if let Some(i) = a.image {
            inputs.push(NewInput {
                asset: i,
                role: "init".into(),
            });
        }
        if let Some(s) = a.soundtrack {
            inputs.push(NewInput {
                asset: s,
                role: "soundtrack".into(),
            });
        }
        let job = NewJob {
            kind: "video.generate".into(),
            project: a.project,
            engine: a.engine,
            params,
            inputs,
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Speak text aloud: a preset voice, a voice designed from a description, \
        a cloned voice from a short sample, or a saved character's voice. Returns a WAV with a \
        waveform preview. You cannot hear it: use audio_transcribe to check the words."
    )]
    async fn speech_generate(
        &self,
        Parameters(a): Parameters<SpeechGenerateArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = a.params.unwrap_or_default();
        params.insert("text".into(), json!(a.text));
        put(&mut params, "voice", a.voice);
        put(&mut params, "voice_description", a.voice_description);
        put(&mut params, "voice_sample_text", a.voice_sample_text);
        put(&mut params, "delivery", a.delivery);
        put(&mut params, "language", a.language);
        put(&mut params, "seed", a.seed);
        let inputs = a
            .voice_sample
            .map(|v| {
                vec![NewInput {
                    asset: v,
                    role: "voice".into(),
                }]
            })
            .unwrap_or_default();
        let job = NewJob {
            kind: "audio.speech".into(),
            project: a.project,
            engine: a.engine,
            params,
            inputs,
            characters: a.character.into_iter().collect(),
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Generate music: an instrumental or a song with sung lyrics, from a style \
        description. Runs on the local GPU; returns audio with a waveform preview, or job ids \
        to follow with jobs_wait."
    )]
    async fn music_generate(
        &self,
        Parameters(a): Parameters<MusicGenerateArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = a.params.unwrap_or_default();
        params.insert("prompt".into(), json!(a.prompt));
        put(&mut params, "lyrics", a.lyrics);
        put(&mut params, "duration_s", a.duration_s);
        put(&mut params, "fit", a.fit);
        put(&mut params, "bpm", a.bpm);
        put(&mut params, "key", a.key);
        put(&mut params, "vocal_language", a.vocal_language);
        put(&mut params, "seed", a.seed);
        put(&mut params, "steps", a.steps);
        let job = NewJob {
            kind: "audio.music".into(),
            project: a.project,
            engine: a.engine,
            params,
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Assemble a finished video from a timeline: clips, images and colour \
        cards in order with cuts or transitions, voice-over, music (levelled, and ducked under \
        the voice automatically), sound effects, burned-in captions from the speech, and \
        titles. Renders an MP4 on this Mac in seconds to a minute; returns it with a contact \
        sheet, its loudness and any warnings (e.g. a voice-over longer than the picture). \
        Pass `project` to keep the edit as a draft: later calls revise it with `patch` and \
        every render is kept as a version (projects_list, project_update)."
    )]
    async fn video_assemble(
        &self,
        Parameters(a): Parameters<VideoAssembleArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        if a.timeline.is_none() && a.project.is_none() {
            return Ok(render::error(
                "video_assemble needs a timeline, or a saved project (see projects_list)",
            ));
        }
        let mut params = Map::new();
        put(&mut params, "timeline", a.timeline);
        put(&mut params, "project", a.project);
        put(&mut params, "patch", a.patch);
        put(&mut params, "title", a.title);
        let job = NewJob {
            kind: "video.assemble".into(),
            params,
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Render motion graphics from a scene you write as an HTML page: a \
        product demo, launch film, explainer, animated titles, charts or UI, with exact text, \
        the product's own fonts and colours, smooth eased motion and motion blur (what video \
        models cannot do). The page draws any moment of the film from the time alone; \
        headless Chrome on this Mac captures every frame. Returns a silent MP4 with a contact \
        sheet; add music, voice-over and captions with video_assemble. Pass `stills_at` to \
        get stills of chosen moments in seconds instead of a render. Load the kinokiln-motion \
        skill before writing a scene."
    )]
    async fn video_motion(
        &self,
        Parameters(a): Parameters<VideoMotionArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = Map::new();
        params.insert("scene".into(), json!(a.scene));
        put(&mut params, "from_s", a.from_s);
        put(&mut params, "to_s", a.to_s);
        put(&mut params, "draft", a.draft);
        put(&mut params, "width", a.width);
        put(&mut params, "height", a.height);
        put(&mut params, "scale", a.scale);
        put(&mut params, "fps", a.fps);
        put(&mut params, "motion_blur", a.motion_blur);
        if let Some(times) = a.stills_at {
            params.insert("times_s".into(), json!(times));
            let mut v = try_tool!(
                self.call("POST", "/api/motion/stills", Some(&Value::Object(params)))
                    .await
            );
            let jpeg = v
                .as_object_mut()
                .and_then(|o| o.remove("jpeg_base64"))
                .and_then(|j| j.as_str().map(str::to_string));
            v["stills"] = json!(
                "the image shows the scene at times_s, left to right then top to bottom, \
                 without motion blur"
            );
            let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(&v))];
            if let Some(jpeg) = jpeg {
                content.push(rmcp::model::ContentBlock::image(jpeg, "image/jpeg"));
            }
            return Ok(CallToolResult::success(content));
        }
        put(&mut params, "title", a.title);
        let job = NewJob {
            kind: "video.motion".into(),
            project: a.project,
            params,
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Transcribe speech in an audio file or a video's soundtrack: text, \
        language and timed segments. Use it to check generated speech or clips with dialogue, \
        since you cannot listen to audio."
    )]
    async fn audio_transcribe(
        &self,
        Parameters(a): Parameters<AudioTranscribeArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = Map::new();
        put(&mut params, "language", a.language);
        put(&mut params, "words", a.words);
        let job = NewJob {
            kind: "audio.transcribe".into(),
            engine: a.engine,
            params,
            inputs: vec![NewInput {
                asset: a.audio,
                role: "init".into(),
            }],
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, false)
            .await
    }

    #[tool(
        description = "Study an existing reel or video, to plan a new film with its structure: \
        every shot with its length, how much moves and the words said over it, the pace, and \
        frames of each shot to look at. Takes a link (Instagram, TikTok, YouTube and others; \
        not private posts) or a video file. Borrow how it is built, never its story, people, \
        words or music."
    )]
    async fn video_study(
        &self,
        Parameters(a): Parameters<VideoStudyArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_of(a.wait_s));
        loop {
            // Asking again says how far it is: first the cuts, then the words.
            let v = try_tool!(
                self.call("POST", "/api/study", Some(&json!({ "video": a.video })))
                    .await
            );
            let Some(jobs) = v["jobs"].as_array() else {
                let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(&v))];
                let sheets = tokio::task::spawn_blocking(move || crate::daemon::study::sheets(&v))
                    .await
                    .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
                for (note, jpeg) in sheets.unwrap_or_else(|e| {
                    tracing::warn!("frames of a studied video: {e:#}");
                    vec![]
                }) {
                    content.push(rmcp::model::ContentBlock::text(note));
                    content.push(rmcp::model::ContentBlock::image(
                        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, jpeg),
                        "image/jpeg",
                    ));
                }
                return Ok(CallToolResult::success(content));
            };
            let ids: Vec<String> = jobs
                .iter()
                .filter_map(|j| j.as_str().map(str::to_string))
                .collect();
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let waited = self
                .wait_jobs(&ids, left.as_secs(), &meta, &peer, false)
                .await?;
            let ended = match self.fetch_jobs(&ids).await {
                Ok(j) => j.iter().all(|j| {
                    // Without the words the rest is still worth having.
                    j.status == crate::models::JobStatus::Succeeded
                        || j.status.is_terminal() && j.kind == "audio.transcribe"
                }),
                Err(r) => return Ok(r),
            };
            if !ended {
                return Ok(waited);
            }
        }
    }

    #[tool(
        description = "Make the person in an existing video say new audio (dubbing, a new \
        line, a translation): the mouth and jaw are repainted in every frame to match the \
        speech, and the audio becomes the clip's sound; everything else stays. The result is \
        as long as the audio (a shorter video plays forward then back). About 10 frames a \
        second, so a 10 s clip takes under a minute."
    )]
    async fn video_lipsync(
        &self,
        Parameters(a): Parameters<VideoLipsyncArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let mut params = Map::new();
        put(&mut params, "audio_in_s", a.audio_in_s);
        put(&mut params, "audio_out_s", a.audio_out_s);
        let job = NewJob {
            kind: "video.lipsync".into(),
            project: a.project,
            engine: a.engine,
            params,
            inputs: vec![
                NewInput {
                    asset: a.video,
                    role: "init".into(),
                },
                NewInput {
                    asset: a.audio,
                    role: "soundtrack".into(),
                },
            ],
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Crop, resize, AI-upscale or remove the background of an image. \
        Crop and resize are instant; upscale and remove_background run on a model."
    )]
    async fn image_transform(
        &self,
        Parameters(a): Parameters<ImageTransformArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        let op = match a.op {
            TransformOp::Crop => "crop",
            TransformOp::Resize => "resize",
            TransformOp::Upscale => "upscale",
            TransformOp::RemoveBackground => "remove_background",
        };
        let mut params = a.params.unwrap_or_default();
        params.insert("op".into(), json!(op));
        put(&mut params, "x", a.x);
        put(&mut params, "y", a.y);
        put(&mut params, "width", a.width);
        put(&mut params, "height", a.height);
        put(&mut params, "scale", a.scale);
        let job = NewJob {
            kind: "image.transform".into(),
            project: a.project,
            engine: a.engine,
            params,
            inputs: vec![NewInput {
                asset: a.image,
                role: "init".into(),
            }],
            ..Default::default()
        };
        let id = try_tool!(self.submit(&job).await);
        self.wait_jobs(&[id], wait_of(a.wait_s), &meta, &peer, true)
            .await
    }

    #[tool(
        description = "Wait for jobs to finish (up to timeout_s) and return their results \
        with previews. Use it for job ids returned by a generate call that was still running."
    )]
    async fn jobs_wait(
        &self,
        Parameters(a): Parameters<JobsWaitArgs>,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
    ) -> ToolResult {
        if a.job_ids.is_empty() {
            return Ok(render::error("job_ids is empty"));
        }
        self.wait_jobs(
            &a.job_ids,
            wait_of(a.timeout_s),
            &meta,
            &peer,
            a.previews.unwrap_or(true),
        )
        .await
    }

    #[tool(description = "List recent jobs, newest first, optionally filtered by status.")]
    async fn jobs_list(&self, Parameters(a): Parameters<JobsListArgs>) -> ToolResult {
        let mut path = format!("/api/jobs?limit={}", a.limit.unwrap_or(20).min(200));
        if let Some(s) = a.status {
            path.push_str(&format!("&status={s}"));
        }
        let v = try_tool!(self.call("GET", &path, None).await);
        let jobs: Vec<Job> = serde_json::from_value(v["jobs"].clone()).unwrap_or_default();
        let c = try_tool!(self.client().await);
        let list: Vec<Value> = jobs
            .iter()
            .map(|j| {
                let mut s = render::job_summary(j, &c.base());
                let prompt = j
                    .params
                    .get("prompt")
                    .or_else(|| j.params.get("instruction"));
                s["prompt"] = prompt.cloned().unwrap_or(Value::Null);
                s
            })
            .collect();
        Ok(render::text(&json!({ "jobs": list })))
    }

    #[tool(description = "Cancel queued or running jobs.")]
    async fn jobs_cancel(&self, Parameters(a): Parameters<JobsCancelArgs>) -> ToolResult {
        let mut out = Vec::new();
        for id in &a.job_ids {
            let v = try_tool!(
                self.call("POST", &format!("/api/jobs/{id}/cancel"), None)
                    .await
            );
            out.push(json!({ "job_id": id, "status": v["job"]["status"], "note": v.get("note") }));
        }
        Ok(render::text(
            &json!({ "jobs": out, "note": "running jobs stop within a few seconds" }),
        ))
    }

    #[tool(description = "Search the asset library (generated and imported media), newest first.")]
    async fn assets_search(&self, Parameters(a): Parameters<AssetsSearchArgs>) -> ToolResult {
        let mut q = vec![format!("limit={}", a.limit.unwrap_or(20).min(200))];
        if let Some(t) = a.query {
            q.push(format!("q={}", urlencode(&t)));
        }
        if let Some(k) = a.kind {
            q.push(format!("kind={}", urlencode(&k)));
        }
        if let Some(t) = a.tag {
            q.push(format!("tag={}", urlencode(&t)));
        }
        let v = try_tool!(
            self.call("GET", &format!("/api/assets?{}", q.join("&")), None)
                .await
        );
        let assets: Vec<crate::models::Asset> =
            serde_json::from_value(v["assets"].clone()).unwrap_or_default();
        let c = try_tool!(self.client().await);
        let list: Vec<Value> = assets
            .iter()
            .map(|a| {
                let mut s = render::asset_summary(a, &c.base());
                s["prompt"] = json!(a.prompt.as_deref().map(|p| truncate(p, 160)));
                s["title"] = json!(a.title);
                s["tags"] = json!(a.tags);
                s["rating"] = json!(a.rating);
                s["origin"] = json!(a.origin);
                s
            })
            .collect();
        let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(
            &json!({ "assets": list }),
        ))];
        if a.thumbnails.unwrap_or(false) {
            content.extend(render::previews(assets.iter(), true));
        }
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "Full details of one asset: file path, prompt, seed, resolved \
        generation parameters, licence, parents and children (lineage), plus a preview."
    )]
    async fn assets_get(&self, Parameters(a): Parameters<AssetsGetArgs>) -> ToolResult {
        let v = try_tool!(
            self.call("GET", &format!("/api/assets/{}", a.asset_id), None)
                .await
        );
        let detail: Option<AssetDetail> = serde_json::from_value(v.clone()).ok();
        let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(&v))];
        if let (Some(times), Some(d)) = (&a.frames_at, &detail) {
            if d.asset.kind != "video" {
                return Ok(render::error("frames_at works on videos only"));
            }
            let times: Vec<f64> = times.iter().take(8).copied().collect();
            let path = std::path::PathBuf::from(&d.asset.path);
            let duration = d.asset.duration_s.unwrap_or(0.0);
            let fps = d.asset.meta.get("fps").and_then(Value::as_f64);
            let grabbed =
                tokio::task::spawn_blocking(move || frames_sheet(&path, &times, duration, fps))
                    .await
                    .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
            match grabbed {
                Ok((jpeg, note)) => {
                    content.push(rmcp::model::ContentBlock::text(note));
                    content.push(rmcp::model::ContentBlock::image(
                        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, jpeg),
                        "image/jpeg",
                    ));
                }
                Err(e) => content.push(rmcp::model::ContentBlock::text(format!(
                    "could not grab frames: {e:#}"
                ))),
            }
        } else if a.preview.unwrap_or(true)
            && let Some(d) = &detail
        {
            content.extend(render::previews(std::iter::once(&d.asset), false));
        }
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "Copy a local file (image, video, audio) into the library so it can be \
        edited, used as a reference, or found later. Identical files are not duplicated."
    )]
    async fn assets_import(&self, Parameters(a): Parameters<AssetsImportArgs>) -> ToolResult {
        let body = json!({ "path": a.path, "title": a.title, "tags": a.tags.unwrap_or_default() });
        let v = try_tool!(self.call("POST", "/api/assets/import", Some(&body)).await);
        Ok(render::text(&v))
    }

    #[tool(
        description = "Set an asset's title, tags or rating, or move it to the Trash or put it back."
    )]
    async fn assets_update(&self, Parameters(a): Parameters<AssetsUpdateArgs>) -> ToolResult {
        let body =
            json!({ "title": a.title, "tags": a.tags, "rating": a.rating, "deleted": a.delete });
        let v = try_tool!(
            self.call("PATCH", &format!("/api/assets/{}", a.asset_id), Some(&body))
                .await
        );
        Ok(render::text(&v))
    }

    #[tool(
        description = "Projects (films in the making): name, versions, the latest render and \
        whether the plan is approved. Pass an id for one in full: its plan, its saved timeline \
        (to write a patch against) and every version with its render."
    )]
    async fn projects_list(&self, Parameters(a): Parameters<ProjectsListArgs>) -> ToolResult {
        let Some(id) = &a.id else {
            let v = try_tool!(self.call("GET", "/api/projects", None).await);
            let none = v["projects"].as_array().is_none_or(|l| l.is_empty());
            let body = json!({
                "projects": v["projects"],
                "note": if none {
                    "No projects yet: pass project when making something to start a draft."
                } else {
                    "Pass an id for the saved timeline and history; revise with \
                     video_assemble(project=id, patch=[...])."
                },
            });
            return Ok(render::text(&body));
        };
        let v = try_tool!(
            self.call("GET", &format!("/api/projects/{}", urlencode(id)), None)
                .await
        );
        let project = &v["project"];
        let body = json!({
            "project": project,
            "use": format!(
                "video_assemble(project=\"{}\") renders the saved timeline; add patch=[...] to \
                 change it first. project_update(revert_to=n) puts an earlier version back.",
                project["id"].as_str().unwrap_or(id)
            ),
        });
        let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(&body))];
        if a.preview.unwrap_or(true)
            && let Some(asset) = project["latest"]["asset_id"].as_str()
            && let Ok(d) = self
                .call("GET", &format!("/api/assets/{asset}"), None)
                .await
            && let Ok(d) = serde_json::from_value::<AssetDetail>(d)
        {
            content.extend(render::previews(std::iter::once(&d.asset), false));
        }
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "Save a film's plan for the person to approve (`plan`, `plan_patch`), \
        record that they approved it (`approve`), or rename a project (draft), set its notes or \
        render title, put an earlier version's timeline back (revert_to), or delete it. Renders \
        stay in the library. Until its plan is approved, only a few sample pictures can be made \
        for a project."
    )]
    async fn project_update(&self, Parameters(a): Parameters<ProjectUpdateArgs>) -> ToolResult {
        let body = json!({
            "name": a.name,
            "notes": a.notes,
            "title": a.title,
            "revert_to": a.revert_to,
            "plan": a.plan,
            "plan_patch": a.plan_patch,
            "approve": a.approve,
            "delete": a.delete.unwrap_or(false),
        });
        let v = try_tool!(
            self.call(
                "PATCH",
                &format!("/api/projects/{}", urlencode(&a.id)),
                Some(&body)
            )
            .await
        );
        Ok(render::text(&v))
    }

    #[tool(
        description = "Saved characters (people, mascots, products) with their descriptions \
        and reference images. Pass an id for one character with all its reference previews."
    )]
    async fn characters_list(&self, Parameters(a): Parameters<CharactersListArgs>) -> ToolResult {
        let c = try_tool!(self.client().await);
        let details: Vec<crate::models::CharacterView> = match &a.id {
            Some(id) => {
                let v = try_tool!(
                    self.call("GET", &format!("/api/characters/{}", urlencode(id)), None)
                        .await
                );
                vec![try_tool!(
                    serde_json::from_value(v["character"].clone())
                        .map_err(|e| render::error(format!("bad character: {e}")))
                )]
            }
            None => {
                let v = try_tool!(self.call("GET", "/api/characters", None).await);
                try_tool!(
                    serde_json::from_value(v["characters"].clone())
                        .map_err(|e| render::error(format!("bad character list: {e}")))
                )
            }
        };
        let list: Vec<Value> = details
            .iter()
            .map(|d| render::character(d, &c.base()))
            .collect();
        let body = if a.id.is_some() {
            list.into_iter().next().unwrap_or(Value::Null)
        } else {
            json!({
                "characters": list,
                "note": if details.is_empty() {
                    "No characters yet: create one with character_save."
                } else {
                    "Use them with image_generate/image_edit characters: [id]."
                },
            })
        };
        let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(&body))];
        if a.previews.unwrap_or(true) {
            // One reference each for a listing; up to four of one character's.
            let refs: Vec<&crate::models::Asset> = if a.id.is_some() {
                details.iter().flat_map(|d| d.ref_assets.iter()).collect()
            } else {
                details
                    .iter()
                    .filter_map(|d| d.ref_assets.first())
                    .collect()
            };
            content.extend(render::previews(refs.into_iter(), true));
        }
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "Create a character, or update one (only the fields given change). \
        A character has a name, an appearance description and reference images; pass it as \
        characters: [id] to image_generate or image_edit to keep it consistent across images."
    )]
    async fn character_save(&self, Parameters(a): Parameters<CharacterSaveArgs>) -> ToolResult {
        let refs = |r: Vec<CharacterRefArg>| -> Vec<Value> {
            r.into_iter()
                .map(|r| json!({"asset": r.image, "label": r.label}))
                .collect()
        };
        let body = json!({
            "id": a.id,
            "name": a.name,
            "description": a.description,
            "refs": a.refs.map(refs),
            "add_refs": a.add_refs.map(refs).unwrap_or_default(),
            "remove_refs": a.remove_refs.unwrap_or_default(),
            "lora": a.lora,
            "voice": a.voice,
            "tags": a.tags,
            "notes": a.notes,
            "delete": a.delete.unwrap_or(false),
        });
        let v = try_tool!(self.call("POST", "/api/characters", Some(&body)).await);
        if v.get("deleted").is_some() {
            return Ok(render::text(&v));
        }
        let d: crate::models::CharacterView = try_tool!(
            serde_json::from_value(v["character"].clone())
                .map_err(|e| render::error(format!("bad character: {e}")))
        );
        let c = try_tool!(self.client().await);
        let mut content = vec![rmcp::model::ContentBlock::text(render::pretty(
            &render::character(&d, &c.base()),
        ))];
        content.extend(render::previews(d.ref_assets.iter(), true));
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "List presets: kind \"style\" (looks, pass as `style` to image_generate), \
        \"angle\" (shot sizes and camera angles, pass as `angle` to image_generate) or \"camera\" (camera moves, pass as `camera` to video_generate)."
    )]
    async fn presets_list(&self, Parameters(a): Parameters<PresetsListArgs>) -> ToolResult {
        let mut path = format!(
            "/api/presets?kind={}",
            urlencode(&a.kind.unwrap_or_else(|| "style".into()))
        );
        if let Some(id) = a.id {
            path.push_str(&format!("&id={}", urlencode(&id)));
        }
        let v = try_tool!(self.call("GET", &path, None).await);
        Ok(render::text(&v))
    }
}

#[tool_handler]
impl ServerHandler for KinokilnMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("kinokiln", crate::VERSION))
            .with_instructions(INSTRUCTIONS)
    }
}

/// The frames on screen at the given times (snapped to the frame showing at each moment,
/// and labelled with that frame's own time), side by side up to 4 a row, as a JPEG that
/// fits the 768 px preview box.
fn frames_sheet(
    path: &std::path::Path,
    times: &[f64],
    duration: f64,
    fps: Option<f64>,
) -> anyhow::Result<(Vec<u8>, String)> {
    let last = (duration - 0.05).max(0.0);
    let times: Vec<f64> = times
        .iter()
        .map(|t| {
            let t = t.clamp(0.0, last);
            match fps.filter(|f| *f > 0.0) {
                Some(f) => (t * f + 1e-6).floor() / f,
                None => t,
            }
        })
        .collect();
    if times.is_empty() {
        anyhow::bail!("no times given");
    }
    let frames = times
        .iter()
        // A hair before the frame's start, so the seek lands on that frame.
        .map(|t| crate::video::frame_at(path, (t - 0.0005).max(0.0)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let cols = times.len().min(4) as u32;
    let cell_w = (768 - (cols - 1) * 4) / cols;
    let sheet = crate::video::contact_sheet(&frames, cols, cell_w)?;
    let img = crate::media::fit_within(&image::DynamicImage::ImageRgb8(sheet), 768)?;
    let mut jpeg = Vec::new();
    img.to_rgb8().write_to(
        &mut std::io::Cursor::new(&mut jpeg),
        image::ImageFormat::Jpeg,
    )?;
    let ts: Vec<String> = times.iter().map(|t| format!("{t:.3}")).collect();
    Ok((
        jpeg,
        format!(
            "frames on screen at {} s (each frame's own start time), left to right then top \
             to bottom",
            ts.join(", ")
        ),
    ))
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
