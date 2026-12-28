//! HTTP API and gallery. Bound to 127.0.0.1 only, plus:
//! - Host must be 127.0.0.1/localhost on our port (blocks DNS rebinding).
//! - A cross-origin `Origin` is rejected (blocks other web pages calling the API).
//! - Mutating requests need the token from `run/daemon.json`, or a same-origin `Origin`
//!   (the gallery page itself).

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_stream::wrappers::BroadcastStream;

use super::{ApiError, Shared, characters, chat, motion, projects, submit, trash};
use crate::models::{AssetDetail, CharacterSave, JobStatus, NewJob, Status};
use crate::presets::Preset;
use crate::store::{AssetQuery, AssetSort, AssetUpdate};

type AppState = Arc<Shared>;
type ApiResult<T> = Result<Json<T>, ApiError>;

const INDEX_HTML: &str = include_str!("gallery/index.html");
const APP_JS: &str = include_str!("gallery/app.js");
const FILM_JS: &str = include_str!("gallery/film.js");
const PLAN_JS: &str = include_str!("gallery/plan.js");
const CHAT_JS: &str = include_str!("gallery/chat.js");
const STYLE_CSS: &str = include_str!("gallery/style.css");
const LOGO_SVG: &str = include_str!("gallery/logo.svg");

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/status", get(status))
        .route("/api/engines", get(engines))
        .route("/api/jobs", get(list_jobs).post(create_job))
        .route("/api/jobs/{id}", get(get_job))
        .route("/api/jobs/{id}/cancel", post(cancel_job))
        .route("/api/assets", get(search_assets))
        .route("/api/library", get(library))
        .route("/api/assets/import", post(import_asset))
        .route("/api/assets/{id}", get(get_asset).patch(update_asset))
        .route("/api/trash/purge", post(purge_trash))
        .route("/api/motion/stills", post(motion_stills))
        .route("/api/presets", get(list_presets))
        .route("/api/characters", get(list_characters).post(save_character))
        .route("/api/characters/{id}", get(get_character))
        .route("/api/projects", get(list_projects))
        .route("/api/projects/{id}", get(get_project).patch(update_project))
        .route("/api/assets/upload", post(upload_asset))
        .route("/api/study", post(study))
        .route("/api/events", get(events))
        .route("/api/shutdown", post(shutdown))
        .merge(chat::routes())
        .route("/files/{id}", get(file))
        .route("/thumbs/{id}", get(thumb))
        .route("/previews/{id}", get(preview))
        .route(
            "/",
            get(|| async { Html(gallery_file("index.html", INDEX_HTML)) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    gallery_file("app.js", APP_JS),
                )
            }),
        )
        .route(
            "/film.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    gallery_file("film.js", FILM_JS),
                )
            }),
        )
        .route(
            "/plan.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    gallery_file("plan.js", PLAN_JS),
                )
            }),
        )
        .route(
            "/chat.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    gallery_file("chat.js", CHAT_JS),
                )
            }),
        )
        .route(
            "/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    gallery_file("style.css", STYLE_CSS),
                )
            }),
        )
        .route(
            "/logo.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    gallery_file("logo.svg", LOGO_SVG),
                )
            }),
        )
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// A gallery file. Release builds serve the embedded copy; debug builds read the source
/// tree on every request, so a change to the page shows on reload without a rebuild.
fn gallery_file(name: &str, embedded: &'static str) -> String {
    if cfg!(debug_assertions) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/daemon/gallery")
            .join(name);
        if let Ok(text) = std::fs::read_to_string(path) {
            return text;
        }
    }
    embedded.to_string()
}

async fn guard(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let ours = [
        format!("127.0.0.1:{}", s.port),
        format!("localhost:{}", s.port),
    ];
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if !ours.iter().any(|o| o == host) {
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }
    let origin = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok());
    let same_origin = origin.is_some_and(|o| ours.iter().any(|h| o == format!("http://{h}")));
    if origin.is_some() && !same_origin {
        return (
            StatusCode::FORBIDDEN,
            "cross-origin requests are not allowed",
        )
            .into_response();
    }
    let mutating = !matches!(*req.method(), Method::GET | Method::HEAD);
    if mutating && !same_origin && !token_ok(headers, &s.token) {
        return (StatusCode::UNAUTHORIZED, "missing or bad x-kinokiln-token").into_response();
    }
    next.run(req).await
}

fn token_ok(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get("x-kinokiln-token")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|t| t == token)
}

async fn healthz(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "ok": true, "version": crate::BUILD, "pid": std::process::id(), "port": s.port }))
}

async fn status(State(s): State<AppState>) -> ApiResult<Status> {
    let rt = s.runtime.read().unwrap();
    // fold from +0.0: an empty f64 sum is -0.0, which prints as "-0".
    let held = rt.loaded.iter().fold(0.0, |acc, l| acc + l.memory_gb);
    let system = s.mem.system();
    let round = |gb: f64| (gb * 10.0).round() / 10.0;
    Ok(Json(Status {
        version: crate::BUILD.into(),
        pid: std::process::id(),
        home: s.paths.home.to_string_lossy().into(),
        gallery_url: s.gallery_url(),
        uptime_s: s.started.elapsed().as_secs_f64(),
        queued: s.store.count_queued()?,
        running: rt.running.clone(),
        keeping_awake: rt.awake,
        memory_used_gb: round(held),
        loaded: rt.loaded.clone(),
        memory_budget_gb: round(super::memory::budget_gb(&s.cfg, system.as_ref(), held)),
        memory_limit_gb: s.cfg.memory_budget_gb,
        memory_reserve_gb: s.cfg.memory_reserve_gb,
        system: system.map(|m| crate::sysmem::SystemMemory {
            total_gb: round(m.total_gb),
            available_gb: round(m.available_gb),
            swap_used_gb: round(m.swap_used_gb),
            ..m
        }),
        allow_noncommercial: s.cfg.allow_noncommercial,
        hf_token: crate::paths::HfToken::detect().describe(),
    }))
}

#[derive(Deserialize)]
struct EngineQuery {
    modality: Option<String>,
    task: Option<String>,
    #[serde(default)]
    all: bool,
}

async fn engines(State(s): State<AppState>, Query(q): Query<EngineQuery>) -> Json<Value> {
    let list: Vec<_> = s
        .registry
        .all()
        .iter()
        .filter(|e| q.all || !e.hidden)
        .filter(|e| q.modality.as_ref().is_none_or(|m| &e.modality == m))
        .filter(|e| q.task.as_ref().is_none_or(|t| e.supports(t)))
        .map(|e| s.registry.info(e, &s.paths, &s.cfg))
        .collect();
    Json(json!({ "engines": list, "allow_noncommercial": s.cfg.allow_noncommercial }))
}

#[derive(Deserialize)]
struct JobsQuery {
    status: Option<String>,
    /// Comma-separated job ids.
    ids: Option<String>,
    limit: Option<usize>,
}

async fn list_jobs(State(s): State<AppState>, Query(q): Query<JobsQuery>) -> ApiResult<Value> {
    let status = match q.status.as_deref() {
        Some(st) => {
            Some(JobStatus::parse(st).ok_or_else(|| ApiError::bad(format!("bad status {st:?}")))?)
        }
        None => None,
    };
    let ids: Option<Vec<String>> = q.ids.map(|ids| {
        ids.split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    });
    let jobs = s
        .store
        .list_jobs(status, ids.as_deref(), q.limit.unwrap_or(50).min(500))?;
    Ok(Json(json!({ "jobs": jobs })))
}

async fn create_job(State(s): State<AppState>, Json(req): Json<NewJob>) -> ApiResult<Value> {
    let shared = s.clone();
    let job = tokio::task::spawn_blocking(move || submit::submit(&shared, req))
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!("submit task: {e}")))??;
    Ok(Json(json!({ "job": job })))
}

async fn get_job(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    let job = s
        .store
        .get_job(&id)?
        .ok_or_else(|| ApiError::not_found(format!("job {id} not found")))?;
    Ok(Json(json!({ "job": job })))
}

async fn cancel_job(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    cancel(&s, &id).await
}

pub(super) async fn cancel(s: &AppState, id: &str) -> ApiResult<Value> {
    let job = s
        .store
        .get_job(id)?
        .ok_or_else(|| ApiError::not_found(format!("job {id} not found")))?;
    if job.status.is_terminal() {
        return Ok(Json(json!({ "job": job, "note": "already finished" })));
    }
    if s.store.cancel_queued(id)? {
        s.emit_job(id);
    } else {
        let _ = s.ctl.send(super::Control::Cancel(id.to_string()));
    }
    Ok(Json(json!({ "job": s.store.get_job(id)? })))
}

#[derive(Deserialize)]
struct AssetsQuery {
    q: Option<String>,
    kind: Option<String>,
    tag: Option<String>,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    include_deleted: bool,
    /// `only` lists the trash.
    deleted: Option<String>,
    min_rating: Option<i64>,
    /// Leave out ingredients (assets something else was made from, and their other takes).
    #[serde(default)]
    finished: bool,
    /// Only finished films.
    #[serde(default)]
    films: bool,
    /// A project's id: its renders and everything they were made from.
    pieces_of: Option<String>,
    #[serde(default)]
    sort: AssetSort,
}

#[derive(Deserialize)]
struct LibraryQuery {
    #[serde(default)]
    finished: bool,
}

async fn library(
    State(s): State<AppState>,
    Query(q): Query<LibraryQuery>,
) -> ApiResult<crate::models::LibraryCounts> {
    Ok(Json(s.store.library_counts(q.finished)?))
}

async fn search_assets(
    State(s): State<AppState>,
    Query(q): Query<AssetsQuery>,
) -> ApiResult<Value> {
    let assets = s.store.search_assets(&AssetQuery {
        text: q.q.filter(|t| !t.trim().is_empty()),
        kind: q.kind,
        tag: q.tag,
        job_id: None,
        limit: q.limit.unwrap_or(50).min(500),
        include_deleted: q.include_deleted,
        only_deleted: q.deleted.as_deref() == Some("only"),
        min_rating: q.min_rating,
        finished: q.finished,
        films: q.films,
        pieces_of: q.pieces_of,
        sort: q.sort,
        offset: q.offset,
    })?;
    Ok(Json(json!({ "assets": assets })))
}

async fn get_asset(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<AssetDetail> {
    let asset = s
        .store
        .get_asset(&id)?
        .ok_or_else(|| ApiError::not_found(format!("asset {id} not found")))?;
    let job_params = match &asset.job_id {
        Some(j) => s.store.get_job(j)?.map(|j| j.params),
        None => None,
    };
    Ok(Json(AssetDetail {
        parents: s.store.parents(&id)?,
        children: s.store.children(&id)?,
        asset,
        job_params,
    }))
}

async fn list_characters(State(s): State<AppState>) -> ApiResult<Value> {
    let shared = s.clone();
    let list = tokio::task::spawn_blocking(move || {
        shared
            .store
            .list_characters()?
            .into_iter()
            .map(|c| characters::detail(&shared, c))
            .collect::<Result<Vec<_>, ApiError>>()
    })
    .await
    .map_err(|e| ApiError::from(anyhow::anyhow!("listing characters: {e}")))??;
    Ok(Json(json!({ "characters": list })))
}

async fn get_character(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    let c = characters::get(&s, &id)?;
    Ok(Json(json!({ "character": characters::detail(&s, c)? })))
}

async fn save_character(
    State(s): State<AppState>,
    Json(req): Json<CharacterSave>,
) -> ApiResult<Value> {
    let shared = s.clone();
    // Saving may import reference files from disk.
    let saved = tokio::task::spawn_blocking(move || -> Result<Value, ApiError> {
        let id = req.id.clone();
        Ok(match characters::save(&shared, req)? {
            Some(c) => json!({ "character": characters::detail(&shared, c)? }),
            None => json!({ "deleted": id }),
        })
    })
    .await
    .map_err(|e| ApiError::from(anyhow::anyhow!("saving character: {e}")))??;
    Ok(Json(saved))
}

async fn list_projects(State(s): State<AppState>) -> ApiResult<Value> {
    let list = s
        .store
        .list_projects()?
        .iter()
        .map(|p| projects::view(&s, p, false))
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Json(json!({ "projects": list })))
}

async fn get_project(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Value> {
    let p = projects::get(&s, &id)?;
    Ok(Json(json!({ "project": projects::view(&s, &p, true)? })))
}

async fn update_project(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(u): Json<crate::models::ProjectUpdate>,
) -> ApiResult<Value> {
    Ok(Json(match projects::update(&s, &id, u)? {
        Some(p) => json!({ "project": projects::view(&s, &p, true)? }),
        None => json!({ "deleted": id }),
    }))
}

#[derive(Deserialize)]
struct ImportBody {
    path: String,
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

/// Stills of a motion scene, taken at once (no job): a sheet to check it by.
async fn motion_stills(
    State(s): State<AppState>,
    Json(b): Json<serde_json::Map<String, Value>>,
) -> ApiResult<Value> {
    Ok(Json(motion::stills(&s, &b).await?))
}

async fn import_asset(State(s): State<AppState>, Json(b): Json<ImportBody>) -> ApiResult<Value> {
    let shared = s.clone();
    let asset = tokio::task::spawn_blocking(move || {
        shared
            .library
            .import(std::path::Path::new(&b.path), b.title, b.tags)
    })
    .await
    .map_err(|e| ApiError::from(anyhow::anyhow!("import task: {e}")))?
    .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    s.emit_asset(&asset);
    Ok(Json(json!({ "asset": asset })))
}

#[derive(Deserialize)]
struct UploadQuery {
    name: String,
}

/// A file dropped on the page, sent as the request's body: a browser does not say where a
/// file is, so it cannot be imported by its path.
async fn upload_asset(
    State(s): State<AppState>,
    Query(q): Query<UploadQuery>,
    body: axum::body::Body,
) -> ApiResult<Value> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;
    const MAX: u64 = 4 << 30;
    // Only the file's own name, whatever it was sent as.
    let name = std::path::Path::new(&q.name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.starts_with('.') && n.len() <= 200)
        .ok_or_else(|| ApiError::bad("the file needs a name"))?
        .to_string();
    let dir = s
        .paths
        .tmp()
        .join(format!("upload-{}", ulid::Ulid::generate()));
    // Removed however this ends, also when the page goes away half way.
    struct Gone(std::path::PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let gone = Gone(dir.clone());
    let path = dir.join(&name);
    let io = |e: std::io::Error| ApiError::from(anyhow::Error::from(e));
    tokio::fs::create_dir_all(&dir).await.map_err(io)?;
    let mut file = tokio::fs::File::create(&path).await.map_err(io)?;
    let mut size = 0;
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|e| ApiError::bad(format!("the file did not arrive: {e}")))?;
        size += chunk.len() as u64;
        if size > MAX {
            return Err(ApiError::bad("files of up to 4 GB can be added here"));
        }
        file.write_all(&chunk).await.map_err(io)?;
    }
    file.flush().await.map_err(io)?;
    drop(file);
    let shared = s.clone();
    let title = std::path::Path::new(&name)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned());
    let asset = tokio::task::spawn_blocking(move || {
        let _gone = gone;
        shared.library.import(&path, title, vec![])
    })
    .await
    .map_err(|e| ApiError::from(anyhow::anyhow!("upload task: {e}")))?
    .map_err(|e| ApiError::bad(format!("{name} could not be added: {e:#}")))?;
    s.emit_asset(&asset);
    Ok(Json(json!({ "asset": asset })))
}

#[derive(Deserialize)]
struct StudyBody {
    video: String,
}

async fn study(State(s): State<AppState>, Json(b): Json<StudyBody>) -> ApiResult<Value> {
    // A file is copied into the library first, which can take a moment.
    let shared = s.clone();
    let v = tokio::task::spawn_blocking(move || super::study::study(&shared, &b.video))
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!("study task: {e}")))??;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct UpdateBody {
    title: Option<String>,
    tags: Option<Vec<String>>,
    rating: Option<i64>,
    deleted: Option<bool>,
}

async fn update_asset(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(b): Json<UpdateBody>,
) -> ApiResult<Value> {
    if let Some(r) = b.rating
        && !(0..=5).contains(&r)
    {
        return Err(ApiError::bad("rating must be 0-5"));
    }
    let asset = s
        .store
        .update_asset(
            &id,
            &AssetUpdate {
                title: b.title,
                tags: b.tags,
                rating: b.rating,
                deleted: b.deleted,
            },
        )?
        .ok_or_else(|| ApiError::not_found(format!("asset {id} not found")))?;
    s.emit_asset(&asset);
    Ok(Json(json!({ "asset": asset })))
}

#[derive(Deserialize)]
struct PurgeBody {
    /// Which trashed assets; everything in the Trash when left out.
    ids: Option<Vec<String>>,
    /// Only report what would go, and how much space it takes.
    #[serde(default)]
    dry_run: bool,
}

/// Delete what is in the Trash for good. Assets outside the Trash are never touched, and
/// those a draft, a character or a waiting job still uses are kept and listed.
async fn purge_trash(
    State(s): State<AppState>,
    Json(b): Json<PurgeBody>,
) -> ApiResult<trash::Purge> {
    let done = tokio::task::spawn_blocking(move || trash::purge(&s, b.ids.as_deref(), b.dry_run))
        .await
        .map_err(|e| ApiError::from(anyhow::anyhow!("purge task: {e}")))??;
    Ok(Json(done))
}

#[derive(Deserialize)]
struct PresetsQuery {
    kind: Option<String>,
    id: Option<String>,
}

async fn list_presets(
    State(s): State<AppState>,
    Query(q): Query<PresetsQuery>,
) -> ApiResult<Value> {
    let kind = q.kind.unwrap_or_else(|| "style".into());
    let presets = s.presets.current();
    if let Some(id) = q.id {
        let p = presets
            .get(&kind, &id)
            .ok_or_else(|| ApiError::not_found(format!("no {kind} preset {id:?}")))?;
        return Ok(Json(json!({ "preset": p })));
    }
    let list: Vec<&Preset> = presets.list(&kind);
    Ok(Json(
        json!({ "kind": kind, "kinds": presets.kinds(), "presets": list }),
    ))
}

async fn events(
    State(s): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let mut shutdown = s.shutdown.subscribe();
    let stream = BroadcastStream::new(s.events.subscribe())
        .filter_map(|msg| async move {
            msg.ok()
                .and_then(|ev| SseEvent::default().json_data(ev).ok())
                .map(Ok)
        })
        // End the stream on shutdown so graceful shutdown is not held open.
        .take_until(async move {
            let _ = shutdown.wait_for(|v| *v).await;
        });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
struct ShutdownQuery {
    #[serde(default)]
    force: bool,
}

async fn shutdown(
    State(s): State<AppState>,
    Query(q): Query<ShutdownQuery>,
) -> Result<Json<Value>, ApiError> {
    let busy = s.runtime.read().unwrap().running.is_some()
        || s.store.count_queued()? > 0
        || s.chats.busy();
    if busy && !q.force {
        return Err(ApiError::conflict(
            "jobs are running or queued; pass ?force=true to stop anyway",
        ));
    }
    let _ = s.shutdown.send(true);
    Ok(Json(json!({ "ok": true })))
}

async fn file(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    serve_asset_file(&s, &id, |a| Some(a.path.clone()), None, range).await
}

async fn thumb(State(s): State<AppState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    serve_asset_file(&s, &id, |a| a.thumb.clone(), Some("image/jpeg"), None).await
}

async fn preview(State(s): State<AppState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    serve_asset_file(&s, &id, |a| a.preview.clone(), Some("image/jpeg"), None).await
}

/// The first and last byte asked for by a `Range` header, for a file of `len` bytes.
/// `None` means the whole file (no range, or one this does not understand, which may be
/// ignored); `Err` means the range starts past the end.
fn byte_range(range: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((from, to)) = range
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.split_once('-'))
    else {
        return Ok(None);
    };
    let (first, last) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(a), Ok(b)) if a <= b => (a, b),
        (Ok(a), _) if to.is_empty() => (a, u64::MAX),
        // "-500": the last 500 bytes.
        (_, Ok(n)) if from.is_empty() && n > 0 => (len.saturating_sub(n), u64::MAX),
        _ => return Ok(None),
    };
    if first >= len {
        return Err(());
    }
    Ok(Some((first, last.min(len - 1))))
}

/// Files are only ever served by asset id, and only from inside the Kinokiln home. They are
/// read as they are sent, and in part when asked (`range`): a browser needs that to jump to
/// a moment in a film.
async fn serve_asset_file(
    s: &Shared,
    id: &str,
    pick: impl Fn(&crate::models::Asset) -> Option<String>,
    mime: Option<&str>,
    range: Option<&str>,
) -> Result<Response, ApiError> {
    let asset = s
        .store
        .get_asset(id)?
        .ok_or_else(|| ApiError::not_found("no such asset"))?;
    let path = pick(&asset).ok_or_else(|| ApiError::not_found("no such file for this asset"))?;
    let path = std::path::PathBuf::from(path);
    if !s.paths.is_within_home(&path) {
        return Err(ApiError::forbidden("file is outside the Kinokiln home"));
    }
    let gone = |e: std::io::Error| ApiError::not_found(format!("{e}"));
    let mut file = tokio::fs::File::open(&path).await.map_err(gone)?;
    let len = file.metadata().await.map_err(gone)?.len();
    let mut out = Response::builder()
        .header(header::CONTENT_TYPE, mime.unwrap_or(&asset.mime))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        );
    let Ok(part) = byte_range(range, len) else {
        return Ok(out
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{len}"))
            .body(Body::empty())
            .unwrap());
    };
    let mut size = len;
    if let Some((first, last)) = part {
        file.seek(std::io::SeekFrom::Start(first))
            .await
            .map_err(gone)?;
        size = last - first + 1;
        out = out
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {first}-{last}/{len}"));
    }
    let chunks = futures::stream::try_unfold(file.take(size), |mut file| async move {
        let mut buf = vec![0; 128 * 1024];
        let n = file.read(&mut buf).await?;
        buf.truncate(n);
        Ok::<_, std::io::Error>((n > 0).then_some((buf, file)))
    });
    Ok(out
        .header(header::CONTENT_LENGTH, size)
        .body(Body::from_stream(chunks))
        .unwrap())
}

#[cfg(test)]
mod tests {
    use super::byte_range;

    #[test]
    fn byte_ranges() {
        assert_eq!(byte_range(None, 100), Ok(None));
        assert_eq!(byte_range(Some("bytes=0-"), 100), Ok(Some((0, 99))));
        assert_eq!(byte_range(Some("bytes=10-19"), 100), Ok(Some((10, 19))));
        assert_eq!(byte_range(Some("bytes=90-500"), 100), Ok(Some((90, 99))));
        assert_eq!(byte_range(Some("bytes=-20"), 100), Ok(Some((80, 99))));
        assert_eq!(byte_range(Some("bytes=-500"), 100), Ok(Some((0, 99))));
        assert_eq!(byte_range(Some("bytes=100-"), 100), Err(()));
        assert_eq!(byte_range(Some("bytes=0-"), 0), Err(()));
        // Not understood: the whole file.
        for odd in [
            "bytes=9-3",
            "bytes=a-b",
            "bytes=0-1,4-5",
            "items=0-1",
            "bytes=-",
        ] {
            assert_eq!(byte_range(Some(odd), 100), Ok(None), "{odd}");
        }
    }
}
