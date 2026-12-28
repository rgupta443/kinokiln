//! The studio page's chat: an assistant for people without a coding agent, on their own API
//! key or a local model. The daemon owns the conversation, so it goes on when the page is
//! closed; the page only shows it.
//!
//! - `settings`: provider, model, keys.
//! - `llm`: one request to the model; `claude` and `openai` are the providers.
//! - `spending`: what it costs, and the credit left.
//! - `tools`: Kinokiln's MCP tools, run in this process.
//! - here: the conversations and the loop.

mod claude;
mod llm;
mod openai;
mod settings;
mod spending;
mod tools;

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{OnceCell, broadcast, watch};
use tokio_stream::wrappers::BroadcastStream;

use self::llm::{Call, Output, Piece, Stop, Usage};
use self::settings::{Active, Change, Provider, Settings};
use self::spending::Spending;
use self::tools::Tools;
use super::{ApiError, Shared};
use crate::paths::Paths;
use crate::util::now;

type AppState = Arc<Shared>;
type ApiResult = Result<Json<Value>, ApiError>;

/// Requests to the model for one message, so that a confused model cannot go on for ever.
const MAX_ROUNDS: usize = 60;
const MAX_MESSAGE: usize = 100_000;
const STOPPED: &str = "The person pressed Stop. Anything this call was making was cancelled.";

pub struct Chats {
    paths: Paths,
    open: Mutex<HashMap<String, Arc<Chat>>>,
    /// Held while the spending file is read, changed and written.
    spending: Mutex<()>,
    /// Started with the first message.
    tools: OnceCell<Tools>,
}

struct Chat {
    path: PathBuf,
    state: Mutex<Live>,
    events: broadcast::Sender<Value>,
}

struct Live {
    saved: Saved,
    /// Set while a message is being answered; send `true` to stop.
    turn: Option<watch::Sender<bool>>,
    /// The reply as far as it has arrived.
    partial: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    id: String,
    title: String,
    created_at: f64,
    updated_at: f64,
    provider: Provider,
    items: Vec<Item>,
    /// The conversation in the provider's format. Only complete exchanges are added: a call
    /// always has its result.
    history: Vec<Value>,
    /// What the history's reasoning is tied to; see [`Saved::unbind`].
    #[serde(default)]
    bound_to: String,
    #[serde(default)]
    usage: Usage,
}

/// What the page shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Item {
    User {
        text: String,
        #[serde(default)]
        assets: Vec<String>,
    },
    Assistant {
        text: String,
    },
    Tool {
        name: String,
        state: ToolState,
        #[serde(default)]
        jobs: Vec<String>,
        #[serde(default)]
        assets: Vec<String>,
        /// Why it failed.
        #[serde(default)]
        error: String,
    },
    /// Something the person should know that the assistant did not say.
    Notice {
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ToolState {
    Running,
    Done,
    Failed,
    Stopped,
}

impl Saved {
    fn summary(&self, running: bool) -> Value {
        json!({ "id": self.id, "title": self.title, "updated_at": self.updated_at,
            "provider": self.provider, "running": running })
    }

    /// A model's reasoning comes signed for one account, model, set of tools and
    /// instructions, and is refused with any other. When one of them has changed, the
    /// conversation goes on without the old reasoning; what was said and done stays.
    fn unbind(&mut self, to: &str) {
        if self.bound_to == to {
            return;
        }
        self.bound_to = to.into();
        for m in &mut self.history {
            if let Some(blocks) = m.get_mut("content").and_then(Value::as_array_mut) {
                blocks.retain(|b| {
                    !matches!(
                        b["type"].as_str(),
                        Some("thinking" | "redacted_thinking" | "fallback")
                    )
                });
            }
        }
        self.history.retain(|m| {
            m["type"] != "reasoning" && m["content"].as_array().is_none_or(|c| !c.is_empty())
        });
        for m in &mut self.history {
            // OpenAI's item ids point at the reasoning they came with.
            if m["type"].is_string()
                && let Some(o) = m.as_object_mut()
            {
                o.remove("id");
            }
        }
    }
}

impl Chat {
    fn new(path: PathBuf, saved: Saved) -> Arc<Self> {
        Arc::new(Self {
            path,
            state: Mutex::new(Live {
                saved,
                turn: None,
                partial: String::new(),
            }),
            events: broadcast::channel(1024).0,
        })
    }

    /// Change the state and tell the page, in one step: a page that connects sees each
    /// change once, in its snapshot or as an event.
    fn update<T>(&self, f: impl FnOnce(&mut Live) -> (T, Option<Value>)) -> T {
        let mut s = self.state.lock().unwrap();
        let (out, event) = f(&mut s);
        if let Some(e) = event {
            let _ = self.events.send(e);
        }
        out
    }

    fn save(&self) {
        let mut s = self.state.lock().unwrap();
        s.saved.updated_at = now();
        let written = serde_json::to_vec(&s.saved)
            .map_err(anyhow::Error::from)
            .and_then(|b| super::write_private(&self.path, &b));
        if let Err(e) = written {
            tracing::error!("saving chat {}: {e:#}", s.saved.id);
        }
    }

    fn push(&self, item: Item) -> usize {
        self.update(|s| {
            let at = s.saved.items.len();
            let event = json!({ "type": "item", "index": at, "item": item });
            s.saved.items.push(item);
            (at, Some(event))
        })
    }

    fn edit(&self, at: usize, f: impl FnOnce(&mut Item)) {
        self.update(|s| {
            let item = &mut s.saved.items[at];
            f(item);
            let event = json!({ "type": "item", "index": at, "item": item });
            ((), Some(event))
        })
    }

    /// Turn what has streamed in so far into an item. Returns it.
    fn settle(&self) -> String {
        let text = self.update(|s| (std::mem::take(&mut s.partial), None));
        if !text.trim().is_empty() {
            self.push(Item::Assistant { text: text.clone() });
        }
        text.trim_end().to_string()
    }
}

impl Chats {
    pub fn new(paths: &Paths) -> Self {
        Self {
            paths: paths.clone(),
            open: Mutex::default(),
            spending: Mutex::default(),
            tools: OnceCell::new(),
        }
    }

    /// Whether a message is being answered.
    pub fn busy(&self) -> bool {
        let open = self.open.lock().unwrap();
        open.values()
            .any(|c| c.state.lock().unwrap().turn.is_some())
    }

    fn spend(
        &self,
        change: impl FnOnce(&mut Spending) -> Result<(), String>,
    ) -> Result<Spending, ApiError> {
        let _held = self.spending.lock().unwrap();
        let mut s = Spending::load(&self.paths)?;
        change(&mut s).map_err(ApiError::bad)?;
        s.save(&self.paths)?;
        Ok(s)
    }

    fn file(&self, id: &str) -> Option<PathBuf> {
        let ok = id.starts_with("c_") && id[2..].chars().all(|c| c.is_ascii_alphanumeric());
        ok.then(|| self.paths.chats().join(format!("{id}.json")))
    }

    fn get(&self, id: &str) -> Result<Arc<Chat>, ApiError> {
        let mut open = self.open.lock().unwrap();
        if let Some(c) = open.get(id) {
            return Ok(c.clone());
        }
        let gone = || ApiError::not_found("this chat no longer exists");
        let path = self.file(id).ok_or_else(gone)?;
        let bytes = std::fs::read(&path).map_err(|_| gone())?;
        let mut saved: Saved = serde_json::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        // Kinokiln stopped in the middle of it.
        for i in &mut saved.items {
            if let Item::Tool { state, .. } = i
                && *state == ToolState::Running
            {
                *state = ToolState::Stopped;
            }
        }
        let chat = Chat::new(path, saved);
        open.insert(id.into(), chat.clone());
        Ok(chat)
    }

    fn list(&self) -> Vec<Value> {
        /// Enough of a saved chat for the list.
        #[derive(Deserialize)]
        struct Head {
            id: String,
            title: String,
            updated_at: f64,
            provider: Provider,
        }
        let running: Vec<String> = {
            let open = self.open.lock().unwrap();
            open.iter()
                .filter(|(_, c)| c.state.lock().unwrap().turn.is_some())
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut heads: Vec<Head> = std::fs::read_dir(self.paths.chats())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|d| d.path().extension().is_some_and(|e| e == "json"))
            .filter_map(|d| serde_json::from_slice(&std::fs::read(d.path()).ok()?).ok())
            .collect();
        heads.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
        heads
            .into_iter()
            .map(|h| {
                json!({ "running": running.contains(&h.id), "id": h.id, "title": h.title,
                    "updated_at": h.updated_at, "provider": h.provider })
            })
            .collect()
    }
}

// ---- answering a message ------------------------------------------------------------

/// Add the person's message and start answering it.
fn begin(s: &AppState, chat: &Arc<Chat>, body: Message, to: Active) -> Result<(), ApiError> {
    let text = body.text.trim().to_string();
    if text.is_empty() && body.assets.is_empty() {
        return Err(ApiError::bad("write a message first"));
    }
    if text.len() > MAX_MESSAGE {
        return Err(ApiError::bad("that message is too long"));
    }
    let mut entry = text.clone();
    for id in &body.assets {
        let a = s
            .store
            .get_asset(id)?
            .filter(|a| a.deleted_at.is_none())
            .ok_or_else(|| ApiError::bad("an attached file is no longer in the library"))?;
        entry.push_str(&format!("\n[Attached from the library: {id} ({})]", a.kind));
    }
    let (stop, stopped) = watch::channel(false);
    {
        let mut live = chat.state.lock().unwrap();
        if live.turn.is_some() {
            return Err(ApiError::conflict(
                "it is still working on your last message",
            ));
        }
        if live.saved.provider != to.provider {
            return Err(ApiError::conflict(
                "this chat began with another service; switch back to it, or start a new chat",
            ));
        }
        live.turn = Some(stop);
        live.saved.history.push(llm::user_entry(entry.trim()));
        let _ = chat
            .events
            .send(json!({ "type": "status", "running": true }));
    }
    chat.push(Item::User {
        text,
        assets: body.assets,
    });
    chat.save();

    let (s, chat) = (s.clone(), chat.clone());
    tokio::spawn(async move {
        // In a task of its own, so that a bug cannot leave the chat "running" for ever.
        let work = tokio::spawn(answer(s, chat.clone(), to, stopped)).await;
        let trouble = match work {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(e) => {
                tracing::error!("chat: {e}");
                Some("Something went wrong in Kinokiln. Try again.".into())
            }
        };
        if let Some(text) = trouble {
            chat.settle();
            chat.push(Item::Notice { text });
        }
        chat.update(|l| {
            l.turn = None;
            let event = json!({ "type": "status", "running": false, "usage": l.saved.usage });
            ((), Some(event))
        });
        chat.save();
    });
    Ok(())
}

/// Ask the model, run its tools, and again until it is done. `Err` is for the person.
async fn answer(
    s: AppState,
    chat: Arc<Chat>,
    to: Active,
    mut stop: watch::Receiver<bool>,
) -> Result<(), String> {
    let tools = s
        .chats
        .tools
        .get_or_try_init(|| Tools::new(&s.paths))
        .await
        .map_err(|e| format!("Could not start the studio's tools: {e:#}"))?;
    let system = format!(
        "{}{}",
        tools.system,
        if to.web { tools::WEB } else { tools::NO_WEB }
    );
    let bound_to = fingerprint(&to, tools);
    let asked_at = now();
    for _ in 0..MAX_ROUNDS {
        let history = chat.update(|l| {
            l.saved.unbind(&bound_to);
            (l.saved.history.clone(), None)
        });
        let mut on = |piece: Piece| match piece {
            Piece::Text(delta) => chat.update(|l| {
                l.partial.push_str(delta);
                ((), Some(json!({ "type": "delta", "text": delta })))
            }),
            Piece::Web => {
                chat.settle();
                let again = matches!(chat.state.lock().unwrap().saved.items.last(),
                    Some(Item::Tool { name, .. }) if name == "web_search");
                if again {
                    return;
                }
                chat.push(Item::Tool {
                    name: "web_search".into(),
                    state: ToolState::Done,
                    jobs: vec![],
                    assets: vec![],
                    error: String::new(),
                });
            }
        };
        let request = llm::Request {
            to: &to,
            system: &system,
            tools: &tools.specs,
            history: &history,
        };
        let reply = tokio::select! {
            r = llm::send(request, &mut on) => r?,
            _ = stop.wait_for(|v| *v) => {
                let text = chat.settle();
                chat.update(|l| {
                    if !text.is_empty() {
                        l.saved.history.push(llm::assistant_entry(&text));
                    }
                    l.saved.history.push(llm::user_entry("[The person pressed Stop.]"));
                    ((), None)
                });
                return Ok(());
            }
        };
        chat.settle();
        chat.update(|l| {
            l.saved.usage += reply.usage;
            let event = json!({ "type": "usage", "usage": l.saved.usage });
            ((), Some(event))
        });
        if reply.usage.cost > 0.0 {
            let added = s.chats.spend(|sp| {
                sp.add(to.provider, reply.usage.cost);
                Ok(())
            });
            if let Err(e) = added {
                tracing::error!("chat spending: {}", e.1);
            }
        }
        match reply.stop {
            Stop::Early(why) => return Err(why),
            Stop::Done => {
                chat.update(|l| {
                    l.saved.history.extend(reply.entries);
                    ((), None)
                });
                return Ok(());
            }
            Stop::Tools => {}
        }
        let mut results = vec![];
        for call in reply.calls {
            let out = run_tool(&s, &chat, tools, &call, asked_at, &mut stop).await;
            results.push((call, out));
        }
        chat.update(|l| {
            l.saved.history.extend(reply.entries);
            l.saved.history.extend(llm::result_entries(&to, &results));
            ((), None)
        });
        chat.save();
        if *stop.borrow() {
            return Ok(());
        }
    }
    Err(
        "It has taken very many steps on this message and was paused. Say \"go on\" to continue."
            .into(),
    )
}

async fn run_tool(
    s: &AppState,
    chat: &Chat,
    tools: &Tools,
    call: &Call,
    asked_at: f64,
    stop: &mut watch::Receiver<bool>,
) -> Output {
    if *stop.borrow() {
        return Output::error(STOPPED);
    }
    let at = chat.push(Item::Tool {
        name: call.name.clone(),
        state: ToolState::Running,
        jobs: vec![],
        assets: vec![],
        error: String::new(),
    });
    let waiting_for = Mutex::new(vec![]);
    let on_jobs = |ids: Vec<String>| {
        *waiting_for.lock().unwrap() = ids.clone();
        chat.edit(at, |i| {
            if let Item::Tool { jobs, .. } = i {
                *jobs = ids;
            }
        });
    };
    let plans = Plans::of(call);
    let done = tokio::select! {
        out = async {
            match plans.too_early(s, asked_at) {
                Some(no) => Output::error(no),
                None => tools.run(call, on_jobs).await,
            }
        } => Some(out),
        _ = stop.wait_for(|v| *v) => None,
    };
    if done.is_none() {
        for id in waiting_for.into_inner().unwrap() {
            if let Err(e) = super::api::cancel(s, &id).await {
                tracing::debug!("chat: cancelling {id}: {}", e.1);
            }
        }
    }
    let (now, out) = match done {
        Some(o) if o.error => (ToolState::Failed, o),
        Some(o) => (ToolState::Done, o),
        None => (ToolState::Stopped, Output::error(STOPPED)),
    };
    if now == ToolState::Done && plans.writes {
        let id = chat.state.lock().unwrap().saved.id.clone();
        if let Err(e) = super::projects::planned_in(s, &plans.project, &id) {
            tracing::error!("chat: {}", e.1);
        }
    }
    chat.edit(at, |i| {
        if let Item::Tool {
            state,
            assets,
            error,
            ..
        } = i
        {
            *state = now;
            *assets = tools::made(&out.text);
            if now == ToolState::Failed {
                *error = out.text.chars().take(600).collect();
            }
        }
    });
    out
}

/// What a call does to a film's plan.
#[derive(Default)]
struct Plans {
    project: String,
    writes: bool,
    approves: bool,
}

impl Plans {
    fn of(call: &Call) -> Self {
        let Ok(i) = &call.input else {
            return Self::default();
        };
        if call.name != "project_update" {
            return Self::default();
        }
        let given = |k: &str| i.get(k).is_some_and(|v| !v.is_null());
        Self {
            project: i.get("id").and_then(Value::as_str).unwrap_or("").into(),
            writes: given("plan") || given("plan_patch"),
            approves: i.get("approve") == Some(&json!(true)),
        }
    }

    /// Approving is the person's: they must have written since the plan last changed.
    fn too_early(&self, s: &Shared, asked_at: f64) -> Option<&'static str> {
        let changed = self
            .approves
            .then(|| super::projects::unapproved_since(s, &self.project))??;
        (changed > asked_at).then_some(
            "The person has not seen this plan yet. End your reply here: the page shows them \
             the plan with an Approve button.",
        )
    }
}

/// What a model's signed reasoning depends on. A hash: the key must not end up in a chat.
fn fingerprint(to: &Active, tools: &Tools) -> String {
    let mut h = Sha256::new();
    for part in [&to.key, &to.model, &to.base_url, &tools.system] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    h.update([to.web as u8]);
    for t in &tools.specs {
        h.update(json!([t.name, t.description, t.schema]).to_string());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---- HTTP ---------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/settings", get(get_settings).post(set_settings))
        .route("/api/chat/settings/{provider}", delete(forget))
        .route("/api/chat/models", get(get_models))
        .route("/api/chat/spending", get(get_spending).post(set_credit))
        .route("/api/chats", get(list).post(create))
        .route("/api/chats/{id}", delete(remove))
        .route("/api/chats/{id}/messages", post(send))
        .route("/api/chats/{id}/stop", post(stop))
        .route("/api/chats/{id}/events", get(events))
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    text: String,
    #[serde(default)]
    assets: Vec<String>,
}

async fn get_settings(State(s): State<AppState>) -> ApiResult {
    Ok(Json(Settings::load(&s.paths)?.public()))
}

/// Save settings once they are known to work: the provider has to answer with its models.
async fn set_settings(State(s): State<AppState>, Json(change): Json<Change>) -> ApiResult {
    let (mut next, mut active) = Settings::load(&s.paths)?
        .with(change)
        .map_err(ApiError::bad)?;
    let models = llm::models(&active).await.map_err(ApiError::bad)?;
    if !models.iter().any(|m| m["id"] == active.model.as_str()) {
        let first = models
            .first()
            .and_then(|m| m["id"].as_str())
            .ok_or_else(|| ApiError::bad("that service has no model to use; load one first"))?;
        active.model = first.into();
        if let Some(a) = next.accounts.get_mut(&active.provider) {
            a.model = active.model;
        }
    }
    next.save(&s.paths)?;
    Ok(Json(json!({ "settings": next.public(), "models": models })))
}

async fn forget(State(s): State<AppState>, Path(provider): Path<Provider>) -> ApiResult {
    let mut settings = Settings::load(&s.paths)?;
    settings.accounts.remove(&provider);
    if settings.provider == Some(provider) {
        settings.provider = None;
    }
    settings.save(&s.paths)?;
    // The next key may be for another account.
    s.chats.spend(|sp| sp.set_credit(provider, None))?;
    Ok(Json(settings.public()))
}

fn active(s: &Shared) -> Result<Active, ApiError> {
    Settings::load(&s.paths)?
        .active()
        .filter(|a| !a.model.is_empty())
        .ok_or_else(|| ApiError::bad("choose a service for the chat first"))
}

#[derive(Deserialize)]
struct ModelsQuery {
    /// A connected service other than the one in use.
    provider: Option<Provider>,
}

async fn get_models(State(s): State<AppState>, Query(q): Query<ModelsQuery>) -> ApiResult {
    let to = match q.provider {
        // One that was never connected has no model, and is not asked.
        Some(p) => Settings::load(&s.paths)?
            .resolve(p)
            .filter(|a| !a.model.is_empty())
            .ok_or_else(|| ApiError::bad("connect that service first"))?,
        None => active(&s)?,
    };
    let models = llm::models(&to).await.map_err(ApiError::bad)?;
    Ok(Json(json!({ "models": models })))
}

/// What the service in use has cost, and what is left.
async fn get_spending(State(s): State<AppState>) -> ApiResult {
    let to = active(&s)?;
    let mut view = Spending::load(&s.paths)?.view(to.provider);
    if spending::is_openrouter(&to) {
        view["service"] = spending::openrouter(&to).await.map_err(ApiError::bad)?;
    }
    Ok(Json(view))
}

#[derive(Deserialize)]
struct CreditBody {
    provider: Provider,
    amount: Option<f64>,
}

async fn set_credit(State(s): State<AppState>, Json(b): Json<CreditBody>) -> ApiResult {
    let all = s.chats.spend(|sp| sp.set_credit(b.provider, b.amount))?;
    Ok(Json(all.view(b.provider)))
}

async fn list(State(s): State<AppState>) -> ApiResult {
    Ok(Json(json!({ "chats": s.chats.list() })))
}

async fn create(State(s): State<AppState>, Json(body): Json<Message>) -> ApiResult {
    let to = active(&s)?;
    let id = format!("c_{:016x}", crate::util::random_u64());
    let path = s.chats.file(&id).expect("a valid id");
    std::fs::create_dir_all(s.paths.chats()).map_err(anyhow::Error::from)?;
    let line = body.text.trim().lines().next().unwrap_or("");
    let mut title: String = line.chars().take(60).collect();
    if title.len() < line.len() {
        title.push('…');
    }
    if title.is_empty() {
        title = "New chat".into();
    }
    let saved = Saved {
        id: id.clone(),
        title,
        created_at: now(),
        updated_at: now(),
        provider: to.provider,
        items: vec![],
        history: vec![],
        bound_to: String::new(),
        usage: Usage::default(),
    };
    let summary = saved.summary(true);
    let chat = Chat::new(path, saved);
    begin(&s, &chat, body, to)?;
    s.chats.open.lock().unwrap().insert(id, chat);
    Ok(Json(json!({ "chat": summary })))
}

async fn send(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Message>,
) -> ApiResult {
    begin(&s, &s.chats.get(&id)?, body, active(&s)?)?;
    Ok(Json(json!({ "ok": true })))
}

async fn stop(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let chat = s.chats.get(&id)?;
    if let Some(t) = &chat.state.lock().unwrap().turn {
        let _ = t.send(true);
    }
    Ok(Json(json!({ "ok": true })))
}

/// Deletes the conversation, not what was made in it.
async fn remove(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let chat = s.chats.get(&id)?;
    if chat.state.lock().unwrap().turn.is_some() {
        return Err(ApiError::conflict("stop this chat before deleting it"));
    }
    std::fs::remove_file(&chat.path).map_err(anyhow::Error::from)?;
    s.chats.open.lock().unwrap().remove(&id);
    Ok(Json(json!({ "ok": true })))
}

/// The conversation as it is, then every change. If the page falls behind, the stream ends
/// and the browser connects again, which starts over with the whole conversation.
async fn events(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let chat = s.chats.get(&id)?;
    let (first, changes) = {
        let l = chat.state.lock().unwrap();
        let first = json!({
            "type": "snapshot", "chat": l.saved.summary(l.turn.is_some()),
            "items": l.saved.items, "partial": l.partial, "usage": l.saved.usage,
        });
        (first, chat.events.subscribe())
    };
    let mut shutdown = s.shutdown.subscribe();
    let stream = futures::stream::once(async { first })
        .chain(
            BroadcastStream::new(changes)
                .take_while(|m| futures::future::ready(m.is_ok()))
                .filter_map(|m| futures::future::ready(m.ok())),
        )
        .filter_map(|v| futures::future::ready(SseEvent::default().json_data(v).ok().map(Ok)))
        .take_until(async move {
            let _ = shutdown.wait_for(|v| *v).await;
        });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_reasoning_is_dropped_only_when_something_changed() {
        let history = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": [
                { "type": "thinking", "thinking": "", "signature": "s" },
                { "type": "tool_use", "id": "t", "name": "x", "input": {} } ] }),
            json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "e" }),
            json!({ "type": "function_call", "id": "fc_1", "call_id": "c" }),
        ];
        let mut s = Saved {
            id: "c_1".into(),
            title: String::new(),
            created_at: 0.0,
            updated_at: 0.0,
            provider: Provider::Claude,
            items: vec![],
            history: history.clone(),
            bound_to: "a".into(),
            usage: Usage::default(),
        };
        s.unbind("a");
        assert_eq!(s.history, history);
        s.unbind("b");
        assert_eq!(s.history.len(), 3);
        assert_eq!(s.history[1]["content"].as_array().unwrap().len(), 1);
        assert_eq!(
            s.history[2],
            json!({ "type": "function_call", "call_id": "c" })
        );
    }

    #[test]
    fn ids_cannot_leave_the_folder() {
        let c = Chats::new(&Paths::new("/tmp/x", "/none"));
        assert!(c.file("c_00ff").is_some());
        for bad in ["c_../a", "a_1", "c_a/b", "c_a.b", ""] {
            assert!(c.file(bad).is_none(), "{bad}");
        }
    }
}
