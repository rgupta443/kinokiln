//! Headless Chrome, driven over the DevTools protocol on a pair of pipes
//! (`--remote-debugging-pipe`): no network port is opened, and the browser runs on a
//! throwaway profile, never the user's own.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::sync::oneshot;

/// Browsers that speak the protocol, most common first.
const KNOWN: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
];

/// The browser to render with: the configured one, else the first installed.
pub fn find(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = configured.map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    KNOWN
        .iter()
        .flat_map(|p| {
            let system = PathBuf::from(p);
            let user = home.as_ref().map(|h| h.join(p.trim_start_matches('/')));
            std::iter::once(system).chain(user)
        })
        .find(|p| p.is_file())
}

pub const MISSING: &str = "motion graphics are rendered with Google Chrome (or Chromium, Edge or \
     Brave), and none was found. Install one, or set `chrome = \"/path/to/the/browser\"` in \
     ~/Kinokiln/config.toml";

fn args(profile: &Path, width: u32, height: u32) -> Vec<String> {
    vec![
        "--headless=new".into(),
        "--remote-debugging-pipe".into(),
        format!("--user-data-dir={}", profile.display()),
        format!("--window-size={width},{height}"),
        "--hide-scrollbars".into(),
        "--mute-audio".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // The same colours on every display.
        "--force-color-profile=srgb".into(),
        // A scene page loads its fonts and images from the folder it is in.
        "--allow-file-access-from-files".into(),
        // Pages in the background must not be slowed: several render at once.
        "--disable-background-timer-throttling".into(),
        "--disable-renderer-backgrounding".into(),
        "--disable-backgrounding-occluded-windows".into(),
        "about:blank".into(),
    ]
}

/// Splits the browser's output into messages: each is JSON followed by a NUL byte.
#[derive(Default)]
struct Framer {
    buf: Vec<u8>,
    scanned: usize,
}

impl Framer {
    fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(i) = self.buf[self.scanned..].iter().position(|b| *b == 0) {
            let end = self.scanned + i;
            let rest = self.buf.split_off(end + 1);
            self.buf.pop();
            out.push(std::mem::replace(&mut self.buf, rest));
            self.scanned = 0;
        }
        self.scanned = self.buf.len();
        out
    }
}

type Reply = oneshot::Sender<Result<Value, String>>;

pub struct Browser {
    child: Mutex<Option<tokio::process::Child>>,
    to_browser: tokio::sync::Mutex<pipe::Sender>,
    pending: Arc<Mutex<HashMap<u64, Reply>>>,
    next_id: AtomicU64,
    reader: tokio::task::JoinHandle<()>,
    /// Errors the pages reported: uncaught exceptions, failed loads, console errors.
    notes: Arc<Mutex<Vec<String>>>,
    profile: PathBuf,
}

fn pipe_pair() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: `fds` is a valid array of two ints; the descriptors it returns are ours.
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        for fd in fds {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

impl Browser {
    /// Start the browser on an empty profile in `profile` (created; removed on close).
    pub async fn launch(
        chrome: &Path,
        profile: &Path,
        width: u32,
        height: u32,
    ) -> anyhow::Result<Arc<Self>> {
        std::fs::create_dir_all(profile)?;
        // The browser reads commands on its descriptor 3 and answers on 4.
        let (browser_reads, we_write) = pipe_pair()?;
        let (we_read, browser_writes) = pipe_pair()?;
        let (r, w) = (browser_reads.as_raw_fd(), browser_writes.as_raw_fd());
        let mut cmd = tokio::process::Command::new(chrome);
        cmd.args(args(profile, width, height))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // SAFETY: only async-signal-safe calls (fcntl, dup2, close) run between fork and
        // exec. Both ends are first copied above 9, in case one already sits on 3 or 4.
        unsafe {
            cmd.pre_exec(move || {
                let (r2, w2) = (
                    libc::fcntl(r, libc::F_DUPFD, 10),
                    libc::fcntl(w, libc::F_DUPFD, 10),
                );
                if r2 < 0 || w2 < 0 || libc::dup2(r2, 3) < 0 || libc::dup2(w2, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(r2);
                libc::close(w2);
                Ok(())
            });
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("starting {}", chrome.display()))?;
        drop((browser_reads, browser_writes));

        let pending: Arc<Mutex<HashMap<u64, Reply>>> = Arc::default();
        let notes: Arc<Mutex<Vec<String>>> = Arc::default();
        let mut from_browser = pipe::Receiver::from_owned_fd(we_read)?;
        let (pending2, notes2) = (pending.clone(), notes.clone());
        let reader = tokio::spawn(async move {
            let mut framer = Framer::default();
            let mut chunk = vec![0u8; 1 << 16];
            loop {
                match from_browser.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for msg in framer.push(&chunk[..n]) {
                            if let Ok(v) = serde_json::from_slice::<Value>(&msg) {
                                dispatch(v, &pending2, &notes2);
                            }
                        }
                    }
                }
            }
            // The browser is gone: nobody waiting will get an answer.
            for (_, reply) in pending2.lock().unwrap().drain() {
                let _ = reply.send(Err("the browser exited".into()));
            }
        });
        Ok(Arc::new(Self {
            child: Mutex::new(Some(child)),
            to_browser: tokio::sync::Mutex::new(pipe::Sender::from_owned_fd(we_write)?),
            pending,
            next_id: AtomicU64::new(1),
            reader,
            notes,
            profile: profile.to_path_buf(),
        }))
    }

    /// One protocol command, for a page (`session`) or the browser itself.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> anyhow::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let mut bytes = serde_json::to_vec(&msg)?;
        bytes.push(0);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        {
            // Held across the write so commands reach the browser in the order sent.
            let mut pipe = self.to_browser.lock().await;
            if let Err(e) = pipe.write_all(&bytes).await {
                self.pending.lock().unwrap().remove(&id);
                bail!("the browser is not answering ({e})");
            }
        }
        match rx.await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(anyhow!("{method}: {e}")),
            Err(_) => Err(anyhow!("{method}: the browser exited")),
        }
    }

    /// What the pages complained about so far.
    pub fn notes(&self) -> Vec<String> {
        let mut seen = Vec::new();
        for n in self.notes.lock().unwrap().iter() {
            if !seen.contains(n) {
                seen.push(n.clone());
            }
        }
        seen
    }

    /// Ask the browser to quit, and make sure it has.
    pub async fn close(&self) {
        let quit = self.call("Browser.close", json!({}), None);
        let _ = tokio::time::timeout(Duration::from_secs(2), quit).await;
        let child = self.child.lock().unwrap().take();
        if let Some(mut child) = child
            && tokio::time::timeout(Duration::from_secs(3), child.wait())
                .await
                .is_err()
        {
            let _ = child.kill().await;
        }
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // A render that was cancelled: the child is killed as it drops.
        self.reader.abort();
        if self.child.lock().unwrap().is_some() {
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }
}

fn dispatch(v: Value, pending: &Mutex<HashMap<u64, Reply>>, notes: &Mutex<Vec<String>>) {
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        if let Some(reply) = pending.lock().unwrap().remove(&id) {
            let _ = reply.send(match v.get("error") {
                Some(e) => Err(e["message"]
                    .as_str()
                    .unwrap_or("protocol error")
                    .to_string()),
                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            });
        }
        return;
    }
    let p = &v["params"];
    let note = match v["method"].as_str() {
        Some("Runtime.exceptionThrown") => Some(exception_text(&p["exceptionDetails"])),
        Some("Log.entryAdded") if p["entry"]["level"] == "error" => {
            let e = &p["entry"];
            let url = e["url"].as_str().map(file_name).unwrap_or_default();
            Some(
                format!("{} {url}", e["text"].as_str().unwrap_or("error"))
                    .trim()
                    .to_string(),
            )
        }
        Some("Runtime.consoleAPICalled") if p["type"] == "error" => Some(
            p["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a["value"].as_str().or(a["description"].as_str()))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    };
    if let Some(n) = note.filter(|n| !n.is_empty()) {
        let mut notes = notes.lock().unwrap();
        if notes.len() < 20 {
            notes.push(n);
        }
    }
}

fn file_name(url: &str) -> String {
    url.rsplit('/').next().unwrap_or(url).to_string()
}

/// An exception as the page author would want to read it: the message and where.
fn exception_text(d: &Value) -> String {
    let what = d["exception"]["description"]
        .as_str()
        .and_then(|s| s.lines().next())
        .or(d["text"].as_str())
        .unwrap_or("error");
    match d["url"].as_str().filter(|u| !u.is_empty()) {
        Some(url) => format!(
            "{what} ({}:{})",
            file_name(url),
            d["lineNumber"].as_u64().unwrap_or(0) + 1
        ),
        None => what.to_string(),
    }
}

/// The longest one step may take (the scene's set-up, or drawing and capturing a frame)
/// before the page counts as stuck.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// One page of the browser showing the scene.
pub struct Page {
    browser: Arc<Browser>,
    session: String,
}

impl Page {
    /// Open the scene at `width`x`height` CSS pixels (`scale` device pixels each), with
    /// `kit` run before the page's own scripts, and wait until it can draw any moment.
    pub async fn open(
        browser: &Arc<Browser>,
        scene: &Path,
        (width, height): (u32, u32),
        scale: f64,
        kit: &str,
    ) -> anyhow::Result<Self> {
        let b = browser;
        let target = b
            .call("Target.createTarget", json!({ "url": "about:blank" }), None)
            .await?;
        let attached = b
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target["targetId"], "flatten": true }),
                None,
            )
            .await?;
        let session = attached["sessionId"]
            .as_str()
            .context("the browser gave no session")?
            .to_string();
        let page = Self {
            browser: b.clone(),
            session,
        };
        for domain in ["Page.enable", "Runtime.enable", "Log.enable"] {
            page.call(domain, json!({})).await?;
        }
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": false }),
        )
        .await?;
        page.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": kit }),
        )
        .await?;
        let url = format!("file://{}", encode_path(scene));
        let nav = page.call("Page.navigate", json!({ "url": url })).await?;
        if let Some(e) = nav["errorText"].as_str().filter(|e| !e.is_empty()) {
            bail!("could not open {}: {e}", scene.display());
        }
        page.wait_ready().await?;
        Ok(page)
    }

    async fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.browser.call(method, params, Some(&self.session)).await
    }

    /// The scene is ready when `seek` exists (a page may load fonts and measure its
    /// layout first), its optional `ready` promise has settled and its fonts are in.
    async fn wait_ready(&self) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let state = self
                .eval(
                    "window.__sceneError ? 'error: ' + window.__sceneError \
                     : document.readyState === 'complete' ? typeof window.seek : 'loading'",
                )
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            if state == "function" {
                break;
            }
            if let Some(e) = state.strip_prefix("error: ") {
                bail!("the scene failed while setting up: {e}");
            }
            if tokio::time::Instant::now() >= deadline {
                bail!(
                    "the scene never became ready: it must call K.film(duration, setup) (or \
                     set window.seek and window.duration itself) within 30 s"
                );
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        self.eval(
            "Promise.resolve(window.ready).then(() => document.fonts.ready).then(() => true)",
        )
        .await
        .context("the scene's `ready` promise failed")?;
        Ok(())
    }

    /// Evaluate an expression in the page, waiting for a promise; the page's own
    /// exceptions come back as errors, and so does a promise that never settles.
    pub async fn eval(&self, expression: &str) -> anyhow::Result<Value> {
        let call = self.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "awaitPromise": true, "returnByValue": true }),
        );
        let r = match tokio::time::timeout(STEP_TIMEOUT, call).await {
            Ok(r) => r?,
            Err(_) => bail!(
                "the page did not finish within {} s (a promise it returned never settled)",
                STEP_TIMEOUT.as_secs()
            ),
        };
        if let Some(d) = r.get("exceptionDetails") {
            bail!("{}", exception_text(d));
        }
        Ok(r["result"]["value"].clone())
    }

    /// The scene at `ms`, as a base64 PNG. `seek` may return a promise (a video reaching
    /// its frame); the capture waits for it.
    pub async fn shot(&self, ms: f64) -> anyhow::Result<String> {
        self.eval(&format!("seek({ms})"))
            .await
            .with_context(|| format!("drawing the scene at {:.3} s", ms / 1000.0))?;
        let capture = self.call(
            "Page.captureScreenshot",
            json!({ "format": "png", "optimizeForSpeed": true }),
        );
        let shot = tokio::time::timeout(STEP_TIMEOUT, capture)
            .await
            .map_err(|_| {
                anyhow!(
                    "the browser did not return a picture of {:.3} s",
                    ms / 1000.0
                )
            })??;
        match shot["data"].as_str() {
            Some(d) => Ok(d.to_string()),
            None => bail!("the browser returned no picture"),
        }
    }
}

/// A path as the path part of a file URL.
fn encode_path(p: &Path) -> String {
    let mut out = String::new();
    for b in p.to_string_lossy().bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_split_on_nul_however_they_arrive() {
        let mut f = Framer::default();
        assert!(f.push(b"{\"id\":").is_empty());
        let got = f.push(b"1}\0{\"id\":2}\0{\"id\"");
        assert_eq!(got, vec![b"{\"id\":1}".to_vec(), b"{\"id\":2}".to_vec()]);
        assert_eq!(f.push(b":3}\0"), vec![b"{\"id\":3}".to_vec()]);
        assert!(f.push(b"").is_empty());
    }

    #[test]
    fn replies_reach_their_caller_and_page_errors_are_kept() {
        let pending: Mutex<HashMap<u64, Reply>> = Mutex::default();
        let notes = Mutex::default();
        let (tx, mut rx) = oneshot::channel();
        pending.lock().unwrap().insert(7, tx);
        dispatch(
            json!({ "id": 7, "result": { "ok": true } }),
            &pending,
            &notes,
        );
        assert_eq!(rx.try_recv().unwrap().unwrap(), json!({ "ok": true }));

        let (tx, mut rx) = oneshot::channel();
        pending.lock().unwrap().insert(8, tx);
        dispatch(
            json!({ "id": 8, "error": { "message": "no such page" } }),
            &pending,
            &notes,
        );
        assert_eq!(rx.try_recv().unwrap().unwrap_err(), "no such page");

        dispatch(
            json!({ "method": "Runtime.exceptionThrown", "params": { "exceptionDetails": {
                "text": "Uncaught", "url": "file:///x/demo.js", "lineNumber": 41,
                "exception": { "description": "ReferenceError: cam is not defined\n    at demo.js:42" } } } }),
            &pending,
            &notes,
        );
        dispatch(
            json!({ "method": "Log.entryAdded", "params": { "entry": {
                "level": "error", "text": "Failed to load resource: net::ERR_FILE_NOT_FOUND",
                "url": "file:///x/fonts/a.woff2" } } }),
            &pending,
            &notes,
        );
        assert_eq!(
            *notes.lock().unwrap(),
            vec![
                "ReferenceError: cam is not defined (demo.js:42)".to_string(),
                "Failed to load resource: net::ERR_FILE_NOT_FOUND a.woff2".to_string(),
            ]
        );
    }

    #[test]
    fn a_scene_path_becomes_a_file_url() {
        assert_eq!(
            encode_path(Path::new("/Users/me/My Scenes/demo #1.html")),
            "/Users/me/My%20Scenes/demo%20%231.html"
        );
    }

    #[test]
    fn a_configured_browser_must_exist() {
        assert_eq!(find(Some("/no/such/browser")), None);
    }
}
