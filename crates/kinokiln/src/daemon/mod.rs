//! `kinokiln serve`: the long-running local daemon.

mod api;
mod assemble;
mod awake;
pub mod characters;
mod chat;
pub mod memory;
mod motion;
pub mod projects;
pub mod protocol;
mod runner;
pub mod study;
pub mod submit;
mod trash;

use std::fs::File;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use anyhow::{Context, bail};
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::sync::{broadcast, mpsc, watch};

use crate::config::Config;
use crate::engines::Registry;
use crate::library::Library;
use crate::models::{Asset, DaemonInfo, Event, LoadedEngine};
use crate::paths::Paths;
use crate::presets::PresetStore;
use crate::store::Store;
use crate::sysmem::{self, Probe};
use crate::util::{now, random_token};
pub use runner::Control;

#[derive(Debug, Default)]
pub struct Runtime {
    pub running: Option<String>,
    pub running_engine: Option<String>,
    pub loaded: Vec<LoadedEngine>,
    /// The Mac is being kept from idling to sleep.
    pub awake: bool,
}

/// State shared by the HTTP handlers and the runner.
pub struct Shared {
    pub paths: Paths,
    pub cfg: Config,
    pub store: Arc<Store>,
    pub library: Library,
    pub registry: Registry,
    pub presets: PresetStore,
    pub events: broadcast::Sender<Event>,
    pub ctl: mpsc::UnboundedSender<Control>,
    pub runtime: RwLock<Runtime>,
    pub token: String,
    pub port: u16,
    pub started: Instant,
    pub shutdown: watch::Sender<bool>,
    /// Memory readings (macOS; scripted in tests).
    pub mem: Arc<dyn Probe>,
    pub chats: chat::Chats,
}

impl Shared {
    pub fn wake(&self) {
        let _ = self.ctl.send(Control::Wake);
    }

    pub fn emit_job(&self, id: &str) {
        if self.events.receiver_count() == 0 {
            return;
        }
        if let Ok(Some(job)) = self.store.get_job(id) {
            let _ = self.events.send(Event::Job { job: Box::new(job) });
        }
    }

    pub fn emit_asset(&self, asset: &Asset) {
        let _ = self.events.send(Event::Asset {
            asset: Box::new(asset.clone()),
        });
    }

    pub fn emit_project(&self, id: &str) {
        let _ = self.events.send(Event::Project { id: id.into() });
    }

    pub fn gallery_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl ApiError {
    pub fn bad(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, msg.into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self(StatusCode::FORBIDDEN, msg.into())
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, msg.into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

/// A running daemon. Dropping it does not stop it; call [`DaemonHandle::stop`].
pub struct DaemonHandle {
    pub info: DaemonInfo,
    pub shared: Arc<Shared>,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    runner: tokio::task::JoinHandle<()>,
    _lock: File,
}

impl DaemonHandle {
    /// Resolves once a shutdown was requested (signal, API, or [`Self::stop`]).
    pub async fn wait_for_shutdown_request(&self) {
        let mut rx = self.shared.shutdown.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }

    pub async fn stop(self) -> anyhow::Result<()> {
        let _ = self.shared.shutdown.send(true);
        let _ = self.shared.ctl.send(Control::Shutdown);
        let _ = self.runner.await;
        let res = self.server.await;
        let _ = std::fs::remove_file(self.shared.paths.daemon_json());
        res??;
        Ok(())
    }
}

/// Start the daemon: lock, open the database, bind, write `run/daemon.json`, spawn the
/// runner and the HTTP server.
pub async fn start(paths: Paths, cfg: Config) -> anyhow::Result<DaemonHandle> {
    start_with(paths, cfg, Arc::new(sysmem::Os)).await
}

/// [`start`] with a given source of memory readings, so tests can script low memory and
/// memory pressure.
pub async fn start_with(
    paths: Paths,
    cfg: Config,
    mem: Arc<dyn Probe>,
) -> anyhow::Result<DaemonHandle> {
    paths.ensure()?;
    let lock = File::create(paths.daemon_lock())?;
    // A previous daemon may still be exiting (unloading workers); give it a moment.
    let mut tries = 0;
    while lock.try_lock().is_err() {
        tries += 1;
        if tries > 100 {
            bail!(
                "another Kinokiln daemon is already running for {}",
                paths.home.display()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let store = Arc::new(Store::open(&paths.db())?);
    let interrupted = store.interrupt_running()?;
    if interrupted > 0 {
        tracing::warn!("{interrupted} job(s) were interrupted by the previous shutdown");
    }
    let registry = Registry::load(&paths.manifests_dir())?;
    let presets = PresetStore::load(&paths)?;
    let library = Library::new(paths.clone(), store.clone());

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", cfg.port))
        .await
        .with_context(|| format!("binding 127.0.0.1:{}", cfg.port))?;
    let port = listener.local_addr()?.port();
    let token = random_token()?;
    let (events, _) = broadcast::channel(256);
    let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
    let (shutdown, _) = watch::channel(false);

    let shared = Arc::new(Shared {
        paths: paths.clone(),
        cfg,
        store,
        library,
        registry,
        presets,
        events,
        ctl: ctl_tx,
        runtime: RwLock::new(Runtime::default()),
        token: token.clone(),
        port,
        started: Instant::now(),
        shutdown,
        mem,
        chats: chat::Chats::new(&paths),
    });

    let info = DaemonInfo {
        pid: std::process::id(),
        port,
        token,
        version: crate::BUILD.into(),
        started_at: now(),
    };
    write_private(&paths.daemon_json(), &serde_json::to_vec_pretty(&info)?)?;

    let runner = tokio::spawn(runner::Runner::new(shared.clone(), ctl_rx).run());
    let app = api::router(shared.clone());
    let mut shutdown_rx = shared.shutdown.subscribe();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.wait_for(|v| *v).await;
            })
            .await
            .context("http server")
    });
    tracing::info!(port, home = %paths.home.display(), "kinokiln daemon listening");

    Ok(DaemonHandle {
        info,
        shared,
        server,
        runner,
        _lock: lock,
    })
}

/// The daemon for the CLI: runs until SIGINT/SIGTERM or `POST /api/shutdown`. A hangup stops
/// it only in the Terminal window it runs in; in the background it outlives whatever started it.
pub async fn serve(paths: Paths) -> anyhow::Result<()> {
    use std::io::IsTerminal;
    use tokio::signal::unix::{SignalKind, signal};
    // Before anything else: until these exist, the signals kill the process without a trace.
    let mut term = signal(SignalKind::terminate())?;
    let mut hup = signal(SignalKind::hangup())?;
    let foreground = std::io::stdin().is_terminal();
    let window_closed = async move {
        while hup.recv().await.is_some() {
            if foreground {
                return;
            }
            tracing::info!("hangup ignored");
        }
        std::future::pending().await
    };
    let cfg = Config::load_or_init(&paths.config())?;
    let handle = start(paths, cfg).await?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => tracing::info!("interrupted"),
        _ = term.recv() => tracing::info!("terminated"),
        _ = window_closed => tracing::info!("its Terminal window closed"),
        _ = handle.wait_for_shutdown_request() => tracing::info!("shutdown requested"),
    }
    handle.stop().await
}

pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}
