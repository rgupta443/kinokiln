//! HTTP client for the daemon, used by the MCP shim and the CLI. Finds the daemon through
//! `run/daemon.json` and can start it in the background.

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::Value;

use crate::models::DaemonInfo;
use crate::paths::Paths;

#[derive(Debug)]
pub enum ClientError {
    /// The daemon could not be reached at all.
    Unreachable(String),
    /// The daemon answered with an error.
    Api { status: u16, message: String },
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Unreachable(m) => write!(f, "the Kinokiln daemon is unreachable: {m}"),
            ClientError::Api { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ClientError {}

#[derive(Clone)]
pub struct DaemonClient {
    http: reqwest::Client,
    pub info: DaemonInfo,
}

impl DaemonClient {
    pub fn new(info: DaemonInfo) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(120))
            .build()
            .expect("http client");
        Self { http, info }
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.info.port)
    }

    pub fn gallery_url(&self) -> String {
        format!("{}/", self.base())
    }

    /// Connect to the running daemon; start one in the background if allowed.
    /// A daemon from a different build is restarted when it is idle.
    pub async fn connect(paths: &Paths, autostart: bool) -> anyhow::Result<Self> {
        if let Some(c) = Self::existing(paths).await {
            if c.info.version == crate::BUILD || !autostart {
                return Ok(c);
            }
            tracing::info!(
                running = %c.info.version,
                ours = crate::BUILD,
                "daemon version differs; restarting it if idle"
            );
            match c.post_value("/api/shutdown", &serde_json::json!({})).await {
                Ok(_) => c.wait_until_gone(Duration::from_secs(15)).await,
                Err(e) => {
                    tracing::warn!("keeping the running daemon: {e}");
                    return Ok(c);
                }
            }
        }
        if !autostart {
            bail!(
                "the Kinokiln daemon is not running (start it with `kinokiln start` or `kinokiln serve`)"
            );
        }
        spawn_daemon(paths)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Some(c) = Self::existing(paths).await {
                return Ok(c);
            }
        }
        bail!(
            "the Kinokiln daemon did not start within 30 s; see {}",
            paths.daemon_log().display()
        )
    }

    /// The daemon described by `daemon.json`, if it answers.
    pub async fn existing(paths: &Paths) -> Option<Self> {
        let text = std::fs::read_to_string(paths.daemon_json()).ok()?;
        let info: DaemonInfo = serde_json::from_str(&text).ok()?;
        let c = Self::new(info);
        let health = c
            .http
            .get(format!("{}/healthz", c.base()))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        let body: Value = health.json().await.ok()?;
        (body["pid"].as_u64() == Some(c.info.pid as u64)).then_some(c)
    }

    /// Wait for the daemon process itself to exit (not just its HTTP server: it keeps
    /// its lock until workers are unloaded).
    pub async fn wait_until_gone(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        let pid = self.info.pid as libc::pid_t;
        while tokio::time::Instant::now() < deadline {
            // Signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid, 0) } != 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn get_value(&self, path: &str) -> Result<Value, ClientError> {
        let req = self.http.get(format!("{}{path}", self.base()));
        self.send(req).await
    }

    pub async fn post_value(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Value, ClientError> {
        let req = self.http.post(format!("{}{path}", self.base())).json(body);
        self.send(req).await
    }

    pub async fn patch_value(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Value, ClientError> {
        let req = self.http.patch(format!("{}{path}", self.base())).json(body);
        self.send(req).await
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value, ClientError> {
        let resp = req
            .header("x-kinokiln-token", &self.info.token)
            .send()
            .await
            .map_err(|e| ClientError::Unreachable(e.to_string()))?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if status.is_success() {
            Ok(body)
        } else {
            let message = body["error"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status}"));
            Err(ClientError::Api {
                status: status.as_u16(),
                message,
            })
        }
    }
}

/// Start `kinokiln serve` detached (own process group, output to the daemon log).
pub fn spawn_daemon(paths: &Paths) -> anyhow::Result<()> {
    paths.ensure()?;
    let exe = std::env::current_exe().context("locating the kinokiln binary")?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.daemon_log())?;
    let mut child = std::process::Command::new(exe)
        .arg("serve")
        .env("KINOKILN_HOME", &paths.home)
        .env("KINOKILN_REPO", &paths.repo)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("starting the daemon")?;
    // Reap it if it exits while we are still alive, so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
