//! End-to-end: a real daemon on a temporary home, real Python workers (the `fake` engine),
//! and the MCP server driven by an in-process MCP client.
//!
//! Needs the worker environment (`kinokiln setup`, i.e. `uv sync` in `engines/`); the
//! daemon creates it on first use if missing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kinokiln::client::DaemonClient;
use kinokiln::config::Config;
use kinokiln::daemon::{self, DaemonHandle};
use kinokiln::mcp::KinokilnMcp;
use kinokiln::paths::{Paths, repo_root};
use kinokiln::sysmem::{self, Pressure, SystemMemory};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use serde_json::{Value, json};

struct Env {
    _home: tempfile::TempDir,
    paths: Paths,
    daemon: DaemonHandle,
    client: DaemonClient,
}

async fn env() -> Env {
    let cfg = Config {
        port: 0,
        cancel_grace_s: 2,
        ..Config::default()
    };
    env_with(cfg, Arc::new(sysmem::Os)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mac_is_kept_awake_until_the_queue_is_empty() {
    let e = env().await;
    let awake = async || e.client.get_value("/api/status").await.unwrap()["keeping_awake"] == true;
    assert!(!awake().await, "nothing to do");

    let slow = json!({ "steps": 400, "step_delay": 0.02 });
    let a = submit(&e.client, fake("a", slow.clone())).await;
    let b = submit(&e.client, fake("b", slow)).await;
    let soon = Duration::from_secs(60);
    wait_status(&e.client, &a, &["running"], soon).await;
    assert!(awake().await);
    // Not let go between two jobs, nor by a cancelled one.
    for (id, next) in [(&a, Some(&b)), (&b, None)] {
        let url = format!("/api/jobs/{id}/cancel");
        e.client.post_value(&url, &json!({})).await.unwrap();
        wait_status(&e.client, id, &["cancelled"], soon).await;
        if let Some(next) = next {
            wait_status(&e.client, next, &["running"], soon).await;
            assert!(awake().await);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while awake().await {
        assert!(Instant::now() < deadline, "still kept awake with no jobs");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    e.daemon.stop().await.unwrap();
}

/// A daemon with its own config and source of memory readings.
async fn env_with(cfg: Config, mem: Arc<dyn sysmem::Probe>) -> Env {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path(), repo_root());
    let daemon = daemon::start_with(paths.clone(), cfg, mem).await.unwrap();
    let client = DaemonClient::connect(&paths, false).await.unwrap();
    Env {
        _home: home,
        paths,
        daemon,
        client,
    }
}

async fn submit(c: &DaemonClient, body: Value) -> String {
    let v = c.post_value("/api/jobs", &body).await.unwrap();
    v["job"]["id"].as_str().unwrap().to_string()
}

async fn job(c: &DaemonClient, id: &str) -> Value {
    c.get_value(&format!("/api/jobs/{id}")).await.unwrap()["job"].clone()
}

async fn wait_status(c: &DaemonClient, id: &str, want: &[&str], timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let j = job(c, id).await;
        if want.contains(&j["status"].as_str().unwrap()) {
            return j;
        }
        assert!(Instant::now() < deadline, "job {id} stuck in {j}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn fake(prompt: &str, extra: Value) -> Value {
    let mut params =
        json!({ "prompt": prompt, "width": 320, "height": 192, "steps": 3, "step_delay": 0.0 });
    params
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    json!({ "kind": "image.generate", "engine": "fake", "params": params })
}

#[tokio::test(flavor = "multi_thread")]
async fn generate_ingests_asset_with_thumbs_and_sidecar() {
    let e = env().await;
    let id = submit(
        &e.client,
        fake("a lighthouse", json!({ "seed": 5, "style": "cinematic" })),
    )
    .await;
    let j = wait_status(
        &e.client,
        &id,
        &["succeeded", "failed"],
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert!(
        j["load_s"].as_f64().is_some(),
        "first job records model load time"
    );
    assert!(j["peak_memory_gb"].as_f64().unwrap() > 0.0);
    // The style was applied, the original prompt kept, the seed fixed.
    assert!(
        j["params"]["prompt"]
            .as_str()
            .unwrap()
            .starts_with("a lighthouse, cinematic film still")
    );
    assert_eq!(j["params"]["prompt_original"], "a lighthouse");
    assert_eq!(j["params"]["seed"], 5);

    let a = &j["assets"][0];
    for key in ["path", "thumb", "preview"] {
        let p = a[key].as_str().unwrap();
        assert!(std::path::Path::new(p).exists(), "{key} missing: {p}");
        assert!(p.starts_with(e.paths.home.to_str().unwrap()));
    }
    assert!(
        std::path::Path::new(a["path"].as_str().unwrap())
            .with_extension("json")
            .exists()
    );
    assert_eq!(
        (a["width"].as_u64(), a["height"].as_u64()),
        (Some(320), Some(192))
    );
    assert_eq!(a["commercial_ok"], true);
    // Job temp dir is cleaned up.
    assert!(!e.paths.job_tmp(&id).exists());

    // A second job on the same engine reuses the warm worker (no load time).
    let id2 = submit(&e.client, fake("second", json!({}))).await;
    let j2 = wait_status(&e.client, &id2, &["succeeded"], Duration::from_secs(30)).await;
    assert!(
        j2["load_s"].is_null(),
        "warm worker should not reload: {j2}"
    );
    assert_ne!(j2["params"]["seed"], Value::Null, "random seed is recorded");

    // Served by id from the gallery.
    let asset_id = a["asset_id"].as_str().or(a["id"].as_str()).unwrap();
    let st = e.client.get_value("/api/status").await.unwrap();
    assert_eq!(st["loaded"][0]["engine"], "fake");
    let detail = e
        .client
        .get_value(&format!("/api/assets/{asset_id}"))
        .await
        .unwrap();
    assert_eq!(detail["job_params"]["seed"], 5);

    // In whole or in part: browsers jump around in a film with Range requests.
    let whole = std::fs::read(a["path"].as_str().unwrap()).unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/files/{asset_id}", e.client.base());
    let r = http.get(&url).send().await.unwrap();
    assert_eq!(
        (r.status().as_u16(), &r.headers()["accept-ranges"]),
        (200, &"bytes".parse().unwrap())
    );
    assert_eq!(r.bytes().await.unwrap(), whole);
    let r = http
        .get(&url)
        .header("range", "bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(
        r.headers()["content-range"],
        format!("bytes 10-19/{}", whole.len())
    );
    assert_eq!(r.bytes().await.unwrap(), whole[10..20]);
    let r = http
        .get(&url)
        .header("range", "bytes=99999999-")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 416);
    e.daemon.stop().await.unwrap();
}

fn memory(available_gb: f64, pressure: Pressure) -> SystemMemory {
    SystemMemory {
        total_gb: 36.0,
        available_gb,
        pressure,
        swap_used_gb: 0.0,
    }
}

fn speech(text: &str) -> Value {
    json!({ "kind": "audio.speech", "engine": "fake-audio", "params": { "text": text } })
}

async fn loaded(c: &DaemonClient) -> Vec<String> {
    let st = c.get_value("/api/status").await.unwrap();
    let mut ids: Vec<String> = st["loaded"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["engine"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

async fn wait_loaded(c: &DaemonClient, want: &[&str], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let got = loaded(c).await;
        if got == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "loaded engines are {got:?}, expected {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn models_share_memory_only_while_the_mac_has_it_to_spare() {
    // The scripted probe gives no footprints, so each worker counts as holding its
    // manifest estimate: fake 0.2 GB, fake-audio 0.1 GB.
    let probe = Arc::new(sysmem::Scripted::new(memory(30.0, Pressure::Normal)));
    let cfg = Config {
        port: 0,
        memory_budget_gb: 26.0,
        memory_reserve_gb: 0.15,
        ..Config::default()
    };
    let e = env_with(cfg, probe.clone()).await;
    let done = Duration::from_secs(60);

    // Plenty available: both engines stay loaded side by side.
    let id = submit(&e.client, fake("first", json!({}))).await;
    wait_status(&e.client, &id, &["succeeded"], done).await;
    let id = submit(&e.client, speech("Hello.")).await;
    let j = wait_status(&e.client, &id, &["succeeded", "failed"], done).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(loaded(&e.client).await, ["fake", "fake-audio"]);
    let st = e.client.get_value("/api/status").await.unwrap();
    assert_eq!(st["system"]["pressure"], "normal");
    assert_eq!(st["system"]["available_gb"], 30.0);
    assert_eq!(st["memory_limit_gb"], 26.0);
    assert_eq!(st["memory_budget_gb"], 26.0);
    assert_eq!(st["memory_used_gb"], 0.3);

    // Other apps took the memory. The budget is now what the workers hold less the
    // reserve, so the next image job unloads the engine it does not need (0.1 + 0.2 GB
    // does not fit in 0.15 GB), then runs anyway although it does not fit alone either.
    probe.set(memory(0.0, Pressure::Normal));
    let st = e.client.get_value("/api/status").await.unwrap();
    assert!(st["memory_budget_gb"].as_f64().unwrap() < 0.3, "{st}");
    let id = submit(&e.client, fake("tight", json!({}))).await;
    let j = wait_status(&e.client, &id, &["succeeded", "failed"], done).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert!(j["load_s"].is_null(), "its own worker stays warm: {j}");
    assert_eq!(loaded(&e.client).await, ["fake"]);
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_pressure_gives_idle_models_back_early() {
    let probe = Arc::new(sysmem::Scripted::new(memory(30.0, Pressure::Normal)));
    let cfg = Config {
        port: 0,
        idle_ttl_s: 600,
        pressure_idle_ttl_s: 1,
        ..Config::default()
    };
    let e = env_with(cfg, probe.clone()).await;
    let done = Duration::from_secs(60);
    // Longer than the runner's idle poll (5 s) plus the pressure TTL.
    let soon = Duration::from_secs(12);

    let id = submit(&e.client, fake("one", json!({}))).await;
    wait_status(&e.client, &id, &["succeeded"], done).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(loaded(&e.client).await, ["fake"], "no pressure: stays warm");

    // macOS starts compressing: the idle worker goes after the short TTL, not 10 minutes.
    probe.set(memory(30.0, Pressure::Warn));
    wait_loaded(&e.client, &[], soon).await;

    // Under pressure a job still runs, and back-to-back jobs keep their worker.
    let a = submit(
        &e.client,
        fake("a", json!({ "steps": 15, "step_delay": 0.1 })),
    )
    .await;
    let b = submit(&e.client, fake("b", json!({}))).await;
    wait_status(&e.client, &a, &["succeeded"], done).await;
    let jb = wait_status(&e.client, &b, &["succeeded"], done).await;
    assert!(
        jb["load_s"].is_null(),
        "the queued job reuses the worker: {jb}"
    );

    // At critical pressure idle workers go at the next poll.
    probe.set(memory(30.0, Pressure::Critical));
    wait_loaded(&e.client, &[], soon).await;
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_under_pressure_unloads_the_engines_it_is_not_using() {
    let probe = Arc::new(sysmem::Scripted::new(memory(30.0, Pressure::Normal)));
    let cfg = Config {
        port: 0,
        // Long enough that only the running job's pressure check can unload anything.
        pressure_idle_ttl_s: 600,
        ..Config::default()
    };
    let e = env_with(cfg, probe.clone()).await;
    let done = Duration::from_secs(60);

    let id = submit(&e.client, speech("Stay loaded.")).await;
    wait_status(&e.client, &id, &["succeeded"], done).await;
    assert_eq!(loaded(&e.client).await, ["fake-audio"]);

    probe.set(memory(30.0, Pressure::Warn));
    let slow = submit(
        &e.client,
        fake("slow", json!({ "steps": 80, "step_delay": 0.1 })),
    )
    .await;
    wait_status(&e.client, &slow, &["running"], done).await;
    wait_loaded(&e.client, &["fake"], Duration::from_secs(6)).await;
    assert_eq!(job(&e.client, &slow).await["status"], "running");
    e.client
        .post_value(&format!("/api/jobs/{slow}/cancel"), &json!({}))
        .await
        .unwrap();
    wait_status(&e.client, &slow, &["cancelled"], done).await;
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_and_crash_are_contained() {
    let e = env().await;

    // Cooperative cancel of a running job.
    let id = submit(
        &e.client,
        fake("slow", json!({ "steps": 400, "step_delay": 0.02 })),
    )
    .await;
    wait_status(&e.client, &id, &["running"], Duration::from_secs(30)).await;
    let t = Instant::now();
    e.client
        .post_value(&format!("/api/jobs/{id}/cancel"), &json!({}))
        .await
        .unwrap();
    let j = wait_status(
        &e.client,
        &id,
        &["cancelled", "failed"],
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(j["status"], "cancelled", "{j}");
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "cancel took {:?}",
        t.elapsed()
    );

    // Cancel of a queued job behind a running one.
    let running = submit(
        &e.client,
        fake("blocker", json!({ "steps": 400, "step_delay": 0.02 })),
    )
    .await;
    let queued = submit(&e.client, fake("queued", json!({}))).await;
    wait_status(&e.client, &running, &["running"], Duration::from_secs(30)).await;
    e.client
        .post_value(&format!("/api/jobs/{queued}/cancel"), &json!({}))
        .await
        .unwrap();
    assert_eq!(job(&e.client, &queued).await["status"], "cancelled");

    // Kill -9 the worker mid-job: that job fails, the daemon survives, the next job works.
    let st = e.client.get_value("/api/status").await.unwrap();
    let pid = st["loaded"][0]["pid"].as_i64().expect("worker pid");
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    let j = wait_status(
        &e.client,
        &running,
        &["failed", "succeeded"],
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(j["status"], "failed");
    assert!(
        j["error"].as_str().unwrap().contains("exited mid-job"),
        "{j}"
    );
    let next = submit(&e.client, fake("after crash", json!({}))).await;
    let j = wait_status(
        &e.client,
        &next,
        &["succeeded", "failed"],
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(j["status"], "succeeded", "{j}");

    // Engine errors fail the job but keep the worker.
    let bad = submit(&e.client, fake("boom", json!({ "fail": true }))).await;
    let j = wait_status(&e.client, &bad, &["failed"], Duration::from_secs(30)).await;
    assert!(j["error"].as_str().unwrap().contains("fake failure"));
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn submit_validation_errors_are_clear() {
    let e = env().await;
    let err = |body: Value| {
        let c = e.client.clone();
        async move {
            c.post_value("/api/jobs", &body)
                .await
                .unwrap_err()
                .to_string()
        }
    };
    assert!(
        err(json!({"kind": "image.generate", "engine": "nope", "params": {"prompt": "x"}}))
            .await
            .contains("unknown engine")
    );
    assert!(
        err(json!({"kind": "image.generate", "engine": "fake", "params": {}}))
            .await
            .contains("prompt is required")
    );
    assert!(err(json!({"kind": "image.generate", "engine": "fake", "params": {"prompt": "x", "aspect": "7:3"}})).await.contains("unknown aspect"));
    assert!(err(json!({"kind": "image.generate", "engine": "fake", "params": {"prompt": "x", "style": "nope"}})).await.contains("unknown style"));
    assert!(
        err(json!({"kind": "image.edit", "engine": "fake", "params": {"instruction": "x"}}))
            .await
            .contains("needs an input image")
    );
    assert!(err(json!({"kind": "image.generate", "engine": "fake", "params": {"prompt": "x"}, "inputs": [{"asset": "a_missing", "role": "reference"}]})).await.contains("not found"));
    assert!(
        err(json!({"kind": "hologram.generate", "params": {}}))
            .await
            .contains("unknown job kind")
    );
    // Pull: needs an engine; engines without weights are always installed.
    assert!(
        err(json!({"kind": "engine.pull"}))
            .await
            .contains("needs an engine")
    );
    assert!(
        err(json!({"kind": "engine.pull", "engine": "fake"}))
            .await
            .contains("already installed")
    );
    // Real engines are not installed in a fresh home: a clear pointer to engines_pull.
    let msg = err(
        json!({"kind": "image.generate", "engine": "z-image-turbo", "params": {"prompt": "x"}}),
    )
    .await;
    assert!(
        msg.contains("not installed") && msg.contains("engines_pull"),
        "{msg}"
    );

    // With reference images and no engine named, an engine that takes references is chosen.
    let src = e.paths.home.join("ref.png");
    image::RgbImage::from_pixel(64, 64, image::Rgb([1, 2, 3]))
        .save(&src)
        .unwrap();
    let v = e
        .client
        .post_value(
            "/api/jobs",
            &json!({"kind": "image.generate", "params": {"prompt": "x", "steps": 1, "step_delay": 0.0},
                    "inputs": [{"asset": src.to_str().unwrap(), "role": "reference"}]}),
        )
        .await
        .unwrap();
    assert_eq!(v["job"]["engine"], "fake");
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn api_rejects_foreign_hosts_origins_and_tokenless_writes() {
    let e = env().await;
    let base = e.client.base();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let r = http
        .get(format!("{base}/api/status"))
        .header("host", "evil.example:80")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "DNS-rebinding host must be refused");
    let r = http
        .get(format!("{base}/api/status"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "cross-origin must be refused");
    let r = http
        .post(format!("{base}/api/jobs"))
        .json(&fake("x", json!({})))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "writes need the token");
    let r = http
        .post(format!("{base}/api/jobs"))
        .header("origin", base.clone())
        .json(&fake("x", json!({})))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "the gallery's own origin may write");
    let r = http.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    e.daemon.stop().await.unwrap();
    assert!(
        !e.paths.daemon_json().exists(),
        "daemon.json is removed on stop"
    );
}

/// What the gallery asks the daemon for: counts for its navigation, the library with
/// ingredients left out, starred and trash views, sorting and paging.
#[tokio::test(flavor = "multi_thread")]
async fn gallery_library_views() {
    let e = env().await;
    let c = &e.client;
    let made = |j: Value| j["assets"][0]["id"].as_str().unwrap().to_string();
    let done = |id: String| async move {
        let j = wait_status(c, &id, &["succeeded", "failed"], Duration::from_secs(60)).await;
        assert_eq!(j["status"], "succeeded", "{j}");
        j
    };
    let first = made(done(submit(c, fake("a lighthouse", json!({}))).await).await);
    let second = made(done(submit(c, fake("a harbour", json!({}))).await).await);
    let edit = json!({ "kind": "image.edit", "engine": "fake",
        "params": { "instruction": "make it night", "steps": 2, "step_delay": 0.0 },
        "inputs": [{ "asset": first, "role": "init" }] });
    let edited = made(done(submit(c, edit).await).await);

    let ids = |query: &'static str| async move {
        let v = c.get_value(&format!("/api/assets?{query}")).await.unwrap();
        let list = v["assets"].as_array().unwrap().clone();
        let ids = list.iter().map(|a| a["id"].as_str().unwrap().to_string());
        ids.collect::<Vec<_>>()
    };
    assert_eq!(
        ids("limit=10").await,
        [edited.as_str(), second.as_str(), first.as_str()]
    );
    assert_eq!(ids("limit=10&sort=oldest").await[0], first);
    assert_eq!(
        ids("limit=1&offset=1").await,
        [second.as_str()],
        "the second page"
    );
    assert_eq!(
        ids("limit=10&films=true").await,
        Vec::<String>::new(),
        "pictures are not films"
    );
    // The lighthouse was edited, so it is an ingredient of the result.
    assert_eq!(
        ids("limit=10&finished=true").await,
        [edited.as_str(), second.as_str()]
    );
    let counts = c.get_value("/api/library").await.unwrap();
    assert_eq!(counts["all"], 3, "{counts}");
    assert_eq!(counts["image"], 3, "{counts}");
    assert_eq!(counts["ingredients"], 1, "{counts}");
    let counts = c.get_value("/api/library?finished=true").await.unwrap();
    assert_eq!(counts["all"], 2, "{counts}");

    // Star, tag and trash through the same PATCH the gallery uses.
    let patch = |id: String, body: Value| async move {
        c.patch_value(&format!("/api/assets/{id}"), &body)
            .await
            .unwrap()
    };
    patch(second.clone(), json!({ "rating": 5, "tags": ["poster"] })).await;
    assert_eq!(ids("limit=10&min_rating=1").await, [second.as_str()]);
    assert_eq!(ids("limit=10&sort=rating").await[0], second);
    patch(edited.clone(), json!({ "deleted": true })).await;
    assert_eq!(ids("limit=10&deleted=only").await, [edited.as_str()]);
    assert_eq!(ids("limit=10").await, [second.as_str(), first.as_str()]);
    let counts = c.get_value("/api/library").await.unwrap();
    assert_eq!(counts["trash"], 1, "{counts}");
    assert_eq!(counts["starred"], 1, "{counts}");
    assert_eq!(counts["ingredients"], 0, "its only use is in the trash");
    assert_eq!(counts["tags"], json!([{ "tag": "poster", "count": 1 }]));
    // Put back.
    patch(edited.clone(), json!({ "deleted": false })).await;
    assert_eq!(ids("limit=10&deleted=only").await, Vec::<String>::new());
    assert_eq!(ids("limit=10").await.len(), 3);
    e.daemon.stop().await.unwrap();
}

/// Emptying the Trash deletes files for good, but only trashed assets, and never one a
/// character (or a draft, or a waiting job) still uses.
#[tokio::test(flavor = "multi_thread")]
async fn emptying_the_trash_frees_disk_and_keeps_what_is_in_use() {
    let e = env().await;
    let c = &e.client;
    let made = |j: Value| j["assets"][0].clone();
    let done = |id: String| async move {
        let j = wait_status(c, &id, &["succeeded", "failed"], Duration::from_secs(60)).await;
        assert_eq!(j["status"], "succeeded", "{j}");
        j
    };
    let id = |a: &Value| a["id"].as_str().unwrap().to_string();
    let path = |a: &Value| std::path::PathBuf::from(a["path"].as_str().unwrap());
    let live = made(done(submit(c, fake("a lighthouse", json!({}))).await).await);
    let reject = made(done(submit(c, fake("a harbour", json!({}))).await).await);
    let face = made(done(submit(c, fake("a portrait", json!({}))).await).await);
    let edit = json!({ "kind": "image.edit", "engine": "fake",
        "params": { "instruction": "make it night", "steps": 2, "step_delay": 0.0 },
        "inputs": [{ "asset": id(&reject), "role": "init" }] });
    let night = made(done(submit(c, edit).await).await);
    c.post_value(
        "/api/characters",
        &json!({ "name": "Maya", "refs": [{ "asset": id(&face) }] }),
    )
    .await
    .unwrap();
    for a in [&reject, &face] {
        c.patch_value(
            &format!("/api/assets/{}", id(a)),
            &json!({ "deleted": true }),
        )
        .await
        .unwrap();
    }
    let purge = |body: Value| async move { c.post_value("/api/trash/purge", &body).await.unwrap() };

    // A dry run says what would go and what stays, and touches nothing.
    let plan = purge(json!({ "dry_run": true })).await;
    assert_eq!(plan["ids"], json!([id(&reject)]), "{plan}");
    assert!(plan["bytes"].as_u64().unwrap() > 0, "{plan}");
    assert_eq!(
        plan["kept"],
        json!([{ "id": id(&face), "used_by": "the character Maya" }])
    );
    assert!(path(&reject).exists());

    // Asking for something that is not in the Trash deletes nothing.
    let none = purge(json!({ "ids": [id(&live)] })).await;
    assert_eq!(none["count"], 0, "{none}");
    assert!(path(&live).exists());

    let gone = purge(json!({})).await;
    assert_eq!(gone["count"], 1, "{gone}");
    assert_eq!(gone["bytes"], plan["bytes"]);
    assert!(!path(&reject).exists() && !path(&reject).with_extension("json").exists());
    assert!(
        path(&face).exists(),
        "the character still needs its reference"
    );
    assert!(
        c.get_value(&format!("/api/assets/{}", id(&reject)))
            .await
            .is_err()
    );
    // What was made from it stays, and no longer lists it.
    let detail = c
        .get_value(&format!("/api/assets/{}", id(&night)))
        .await
        .unwrap();
    assert_eq!(detail["parents"], json!([]), "{detail}");
    let counts = c.get_value("/api/library").await.unwrap();
    assert_eq!(counts["trash"], 1, "{counts}");
    assert_eq!(counts["all"], 2, "{counts}");
    e.daemon.stop().await.unwrap();
}

fn text_of(r: &CallToolResult) -> Value {
    let t = r
        .content
        .iter()
        .find_map(|c| c.as_text())
        .expect("text block");
    serde_json::from_str(&t.text).unwrap_or_else(|_| Value::String(t.text.clone()))
}

fn images_of(r: &CallToolResult) -> usize {
    r.content
        .iter()
        .filter(|c| matches!(c, ContentBlock::Image(_)))
        .count()
}

fn args(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tools_end_to_end() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();

    let tools: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for name in [
        "status",
        "engines_list",
        "image_generate",
        "image_edit",
        "image_transform",
        "jobs_wait",
        "jobs_list",
        "jobs_cancel",
        "assets_search",
        "assets_get",
        "assets_import",
        "assets_update",
        "presets_list",
        "characters_list",
        "character_save",
        "video_generate",
        "speech_generate",
        "music_generate",
        "audio_transcribe",
        "video_assemble",
    ] {
        assert!(
            tools.contains(&name.to_string()),
            "missing tool {name}; have {tools:?}"
        );
    }

    let call = |name: &'static str, a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap()
        }
    };

    // Generate two images and get both back inline.
    let r = call(
        "image_generate",
        json!({ "prompt": "a red fox in snow", "engine": "fake", "aspect": "3:2", "n": 2, "seed": 10,
                "params": { "steps": 2, "step_delay": 0.0 }, "wait_s": 60 }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let body = text_of(&r);
    let jobs = body["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|j| j["status"] == "succeeded"), "{body}");
    assert_eq!(jobs[1]["seed"], 11, "n>1 uses consecutive seeds");
    assert_eq!(images_of(&r), 2, "one preview per image");
    let first = jobs[0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(jobs[0]["assets"][0]["width"], 1216);

    // Measure preview payload size (the tool-output budget).
    let preview_bytes: usize = r
        .content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Image(i) => Some(i.data.len()),
            _ => None,
        })
        .sum();
    eprintln!("two 768px previews = {} KB of base64", preview_bytes / 1024);
    assert!(preview_bytes < 400_000);

    // Edit it: lineage points back to the original.
    let r = call(
        "image_edit",
        json!({ "image": first, "instruction": "make it night", "engine": "fake",
                "params": { "steps": 2, "step_delay": 0.0 } }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let edited = body["jobs"][0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = call("assets_get", json!({ "asset_id": edited })).await;
    let detail = text_of(&r);
    assert_eq!(detail["parents"][0]["asset_id"], first);
    assert_eq!(detail["parents"][0]["role"], "init");
    assert_eq!(images_of(&r), 1);

    // Native crop is instant and also linked.
    let r = call(
        "image_transform",
        json!({ "image": edited, "op": "crop", "x": 0, "y": 0, "width": 100, "height": 50 }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    assert_eq!(body["jobs"][0]["assets"][0]["width"], 100);

    // Import a file by absolute path, then use the path directly as an edit input.
    let src = e.paths.home.join("outside.png");
    image::RgbImage::from_pixel(300, 200, image::Rgb([200, 50, 50]))
        .save(&src)
        .unwrap();
    let r = call(
        "assets_import",
        json!({ "path": src.to_str().unwrap(), "title": "red", "tags": ["test"] }),
    )
    .await;
    let imported = text_of(&r)["asset"]["id"].as_str().unwrap().to_string();
    let r = call("assets_search", json!({ "tag": "test" })).await;
    assert_eq!(text_of(&r)["assets"][0]["asset_id"], imported);
    let r = call(
        "image_edit",
        json!({ "image": src.to_str().unwrap(), "instruction": "x", "engine": "fake",
                "params": { "steps": 1, "step_delay": 0.0 } }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");

    // wait_s = 0 returns immediately with a hint; jobs_wait finishes it.
    let r = call(
        "image_generate",
        json!({ "prompt": "later", "engine": "fake", "params": { "steps": 10, "step_delay": 0.05 }, "wait_s": 0 }),
    )
    .await;
    let body = text_of(&r);
    let id = body["jobs"][0]["job_id"].as_str().unwrap().to_string();
    assert!(
        body["next"].as_str().unwrap().contains("jobs_wait"),
        "{body}"
    );
    let r = call("jobs_wait", json!({ "job_ids": [id], "timeout_s": 60 })).await;
    assert_eq!(text_of(&r)["jobs"][0]["status"], "succeeded");

    // Errors come back as tool errors with a readable message.
    let r = call("image_generate", json!({ "prompt": "x", "engine": "nope" })).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text_of(&r).as_str().unwrap().contains("unknown engine"));

    let r = call("presets_list", json!({})).await;
    assert!(text_of(&r)["presets"].as_array().unwrap().len() >= 6);
    let r = call("status", json!({})).await;
    assert!(
        text_of(&r)["gallery_url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    let r = call("jobs_list", json!({ "limit": 3 })).await;
    assert_eq!(text_of(&r)["jobs"].as_array().unwrap().len(), 3);

    client.cancel().await.unwrap();
    e.daemon.stop().await.unwrap();
}

/// A daemon restarted on the same port still answers, but with a new token. The MCP server
/// has to read it again rather than fail every write from then on.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_follows_a_daemon_restarted_on_the_same_port() {
    let e = env().await;
    let port = e.client.info.port;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let generate = || async {
        client
            .call_tool(
                CallToolRequestParams::new("image_generate").with_arguments(args(json!({
                    "prompt": "a red fox in snow", "engine": "fake",
                    "params": { "steps": 2, "step_delay": 0.0 }, "wait_s": 60,
                }))),
            )
            .await
            .unwrap()
    };

    let r = generate().await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));

    e.daemon.stop().await.unwrap();
    let cfg = Config {
        port,
        cancel_grace_s: 2,
        ..Config::default()
    };
    let daemon = daemon::start_with(e.paths.clone(), cfg, Arc::new(sysmem::Os))
        .await
        .unwrap();
    let again = DaemonClient::connect(&e.paths, false).await.unwrap();
    assert_eq!(again.info.port, port);
    assert_ne!(again.info.token, e.client.info.token);

    let r = generate().await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));

    client.cancel().await.unwrap();
    daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn characters_end_to_end() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let call = |name: &'static str, a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap()
        }
    };

    // Two images to use as references: one by asset id, one by file path.
    let r = call(
        "image_generate",
        json!({ "prompt": "portrait of a woman", "engine": "fake", "n": 2, "seed": 1,
                "params": { "steps": 1, "step_delay": 0.0 } }),
    )
    .await;
    let body = text_of(&r);
    let face = body["jobs"][0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let body_path = body["jobs"][1]["assets"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let body_id = body["jobs"][1]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    let r = call("characters_list", json!({})).await;
    assert_eq!(text_of(&r)["characters"], json!([]));

    let r = call(
        "character_save",
        json!({ "name": "Maya Chen", "description": "woman in her thirties, short curly red hair.",
                "refs": [{ "image": face, "label": "face" }, { "image": body_path, "label": "full body" }] }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let c = text_of(&r);
    assert_eq!(c["id"], "maya-chen");
    assert_eq!(
        c["refs"][1]["asset_id"], body_id,
        "a path is resolved to its existing asset"
    );
    assert_eq!(c["refs"][0]["label"], "face");
    assert_eq!(images_of(&r), 2, "reference previews");

    // The same name again is a conflict, not a silent overwrite.
    let r = call("character_save", json!({ "name": "Maya Chen" })).await;
    assert_eq!(r.is_error, Some(true));

    // Generate with the character: refs become inputs, the prompt says who is who.
    let r = call(
        "image_generate",
        json!({ "prompt": "Maya Chen reading in a cafe", "characters": ["maya-chen"],
                "params": { "steps": 1, "step_delay": 0.0 } }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    assert_eq!(
        body["jobs"][0]["engine"], "fake",
        "picked an engine that takes references"
    );
    let job_id = body["jobs"][0]["job_id"].as_str().unwrap().to_string();
    let made = body["jobs"][0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let j = job(&e.client, &job_id).await;
    let prompt = j["params"]["prompt"].as_str().unwrap();
    assert!(
        prompt.ends_with(
            "Maya Chen reading in a cafe. Maya Chen is the subject shown in images 1 and 2: \
             woman in her thirties, short curly red hair."
        ),
        "{prompt}"
    );
    assert_eq!(
        j["params"]["prompt_original"],
        "Maya Chen reading in a cafe"
    );
    assert_eq!(j["params"]["characters"], json!(["maya-chen"]));
    let roles: Vec<(&str, &str)> = j["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["asset_id"].as_str().unwrap(), i["role"].as_str().unwrap()))
        .collect();
    assert_eq!(
        roles,
        [
            (face.as_str(), "reference"),
            (body_id.as_str(), "reference")
        ]
    );

    let a = e
        .client
        .get_value(&format!("/api/assets/{made}"))
        .await
        .unwrap();
    assert_eq!(a["character_id"], "maya-chen");
    assert_eq!(a["tags"], json!(["character:maya-chen"]));
    assert_eq!(
        a["parents"].as_array().unwrap().len(),
        2,
        "lineage to the references"
    );
    let r = call("assets_search", json!({ "tag": "character:maya-chen" })).await;
    assert_eq!(text_of(&r)["assets"].as_array().unwrap().len(), 1);

    // Edit with the character: the edited image stays image 1.
    let r = call(
        "image_edit",
        json!({ "image": made, "instruction": "put Maya Chen at the window", "characters": ["maya-chen"],
                "engine": "fake", "params": { "steps": 1, "step_delay": 0.0 } }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let j = job(&e.client, body["jobs"][0]["job_id"].as_str().unwrap()).await;
    assert!(
        j["params"]["instruction"]
            .as_str()
            .unwrap()
            .contains("shown in images 2 and 3")
    );
    assert_eq!(j["inputs"][0]["role"], "init");

    // Update: drop a reference, change the description; list shows the image count.
    let r = call(
        "character_save",
        json!({ "id": "maya-chen", "remove_refs": [body_id], "description": "red curly hair" }),
    )
    .await;
    let c = text_of(&r);
    assert_eq!(c["refs"].as_array().unwrap().len(), 1);
    assert_eq!(c["description"], "red curly hair");
    let r = call("characters_list", json!({})).await;
    let list = text_of(&r);
    assert_eq!(list["characters"][0]["images"], 2);
    assert_eq!(images_of(&r), 1);

    // Errors are clear.
    let r = call(
        "image_generate",
        json!({ "prompt": "x", "characters": ["nobody"], "engine": "fake" }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(format!("{:?}", text_of(&r)).contains("unknown character"));
    let r = call(
        "image_transform",
        json!({ "image": made, "op": "crop", "width": 10, "height": 10 }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "transform is unaffected");
    let err = e
        .client
        .post_value(
            "/api/jobs",
            &json!({ "kind": "image.transform", "params": { "op": "crop", "width": 5, "height": 5 },
                     "inputs": [{ "asset": made, "role": "init" }], "characters": ["maya-chen"] }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("characters apply to image generation"),
        "{err}"
    );

    // Delete: the record goes, the images stay.
    let r = call(
        "character_save",
        json!({ "id": "maya-chen", "delete": true }),
    )
    .await;
    assert_ne!(r.is_error, Some(true));
    let r = call("characters_list", json!({})).await;
    assert_eq!(text_of(&r)["characters"], json!([]));
    assert!(
        e.client
            .get_value(&format!("/api/assets/{made}"))
            .await
            .is_ok()
    );

    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn video_end_to_end() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let call = |name: &'static str, a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap()
        }
    };

    // Text to video with sound: 2 s at 24 fps snaps to 49 frames (8n+1).
    let r = call(
        "video_generate",
        json!({ "prompt": "a paper boat drifting", "engine": "fake-video", "aspect": "16:9",
                "duration_s": 2.0, "audio": true, "seed": 3, "wait_s": 60 }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let body = text_of(&r);
    let first = &body["jobs"][0];
    assert_eq!(first["status"], "succeeded", "{body}");
    let a = &first["assets"][0];
    assert_eq!(a["kind"], "video");
    assert_eq!(
        (a["width"].as_u64(), a["height"].as_u64()),
        (Some(768), Some(448))
    );
    assert!(
        (a["duration_s"].as_f64().unwrap() - 49.0 / 24.0).abs() < 0.1,
        "{a}"
    );
    assert_eq!(a["has_audio"], true);
    assert_eq!(
        images_of(&r),
        1,
        "the contact sheet comes back as the preview"
    );
    let clip = a["asset_id"].as_str().unwrap().to_string();
    let j = job(&e.client, first["job_id"].as_str().unwrap()).await;
    assert_eq!(j["params"]["frames"], 49);
    assert_eq!(j["params"]["task"], "t2v");

    let d = e
        .client
        .get_value(&format!("/api/assets/{clip}"))
        .await
        .unwrap();
    assert!(
        std::path::Path::new(d["thumb"].as_str().unwrap()).exists(),
        "poster"
    );
    assert!(
        std::path::Path::new(d["preview"].as_str().unwrap()).exists(),
        "contact sheet"
    );
    assert_eq!(d["meta"]["frames"], 49);

    // Image to video: the start image's portrait shape is kept, lineage points to it.
    let r = call(
        "image_generate",
        json!({ "prompt": "still", "engine": "fake", "aspect": "4:5",
                "params": { "steps": 1, "step_delay": 0.0 } }),
    )
    .await;
    let still = text_of(&r)["jobs"][0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = call(
        "video_generate",
        json!({ "prompt": "slow push in", "image": still, "engine": "fake-video", "duration_s": 1.0 }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let v = &body["jobs"][0]["assets"][0];
    assert_eq!(
        (v["width"].as_u64(), v["height"].as_u64()),
        (Some(608), Some(768))
    );
    assert_eq!(v["has_audio"], false);
    let d = e
        .client
        .get_value(&format!("/api/assets/{}", v["asset_id"].as_str().unwrap()))
        .await
        .unwrap();
    assert_eq!(d["parents"][0]["asset_id"], still);
    assert_eq!(d["parents"][0]["role"], "init");

    // A camera preset becomes part of the prompt; the user's words are kept separately.
    let r = call(
        "video_generate",
        json!({ "prompt": "a lighthouse at dusk", "engine": "fake-video", "camera": "dolly-in",
                "duration_s": 1.0 }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let j = job(&e.client, body["jobs"][0]["job_id"].as_str().unwrap()).await;
    assert_eq!(
        j["params"]["prompt"],
        "a lighthouse at dusk, the camera slowly dollies in toward the subject in one smooth continuous move"
    );
    assert_eq!(j["params"]["prompt_original"], "a lighthouse at dusk");
    // Style presets written for stills are refused on video rather than silently applied.
    let r = call(
        "video_generate",
        json!({ "prompt": "x", "engine": "fake-video", "params": { "style": "cinematic" } }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));

    // Clear errors.
    let r = call(
        "video_generate",
        json!({ "prompt": "x", "engine": "fake-video", "camera": "no-such-move" }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(format!("{:?}", text_of(&r)).contains("unknown camera preset"));
    let err = e
        .client
        .post_value(
            "/api/jobs",
            &json!({ "kind": "video.generate", "engine": "fake-video", "params": { "prompt": "x" },
                     "characters": ["maya"] }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("make a still of the character"),
        "{err}"
    );
    let r = call("video_generate", json!({ "prompt": "x", "engine": "fake" })).await;
    assert_eq!(r.is_error, Some(true), "an image engine cannot do t2v");

    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_end_to_end() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let call = |name: &'static str, a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap()
        }
    };

    // Speech with a preset voice: an audio asset with a waveform preview.
    let r = call(
        "speech_generate",
        json!({ "text": "Hello from the studio. This is a test.", "voice": "Aiden",
                "engine": "fake-audio", "seed": 5 }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let body = text_of(&r);
    let first = &body["jobs"][0];
    assert_eq!(first["status"], "succeeded", "{body}");
    let a = &first["assets"][0];
    assert_eq!(a["kind"], "audio");
    assert!(a["duration_s"].as_f64().unwrap() > 2.0, "{a}");
    assert_eq!(a["sample_rate"], 24000);
    assert_eq!(images_of(&r), 1, "the waveform comes back as the preview");
    let speech = a["asset_id"].as_str().unwrap().to_string();
    let j = job(&e.client, first["job_id"].as_str().unwrap()).await;
    assert_eq!(j["params"]["mode"], "preset");
    assert_eq!(j["params"]["voice"], "aiden");
    let d = e
        .client
        .get_value(&format!("/api/assets/{speech}"))
        .await
        .unwrap();
    assert_eq!(d["prompt"], "Hello from the studio. This is a test.");
    assert!(std::path::Path::new(d["thumb"].as_str().unwrap()).exists());

    // Transcribing it: the transcript is the job's result and is remembered on the asset.
    let r = call(
        "audio_transcribe",
        json!({ "audio": speech, "engine": "fake-audio", "words": true }),
    )
    .await;
    let body = text_of(&r);
    let t = &body["jobs"][0];
    assert_eq!(t["status"], "succeeded", "{body}");
    assert_eq!(t["assets"].as_array().unwrap().len(), 0);
    assert_eq!(t["source_asset_id"], speech.as_str());
    assert!(
        t["transcript"]["text"]
            .as_str()
            .unwrap()
            .starts_with("word0")
    );
    assert!(t["transcript"]["segments"][0]["words"].is_array());
    let r = call(
        "assets_get",
        json!({ "asset_id": speech, "preview": false }),
    )
    .await;
    let got = text_of(&r);
    assert!(
        got.to_string().contains("word0"),
        "transcript on the asset: {got}"
    );

    // A designed voice, and a cloned one (from the speech we just made).
    let r = call(
        "speech_generate",
        json!({ "text": "Designed.", "voice_description": "a deep calm voice", "engine": "fake-audio" }),
    )
    .await;
    let j = job(
        &e.client,
        text_of(&r)["jobs"][0]["job_id"].as_str().unwrap(),
    )
    .await;
    assert_eq!(j["params"]["mode"], "design");
    let r = call(
        "speech_generate",
        json!({ "text": "Cloned.", "voice_sample": speech, "voice_sample_text": "Hello",
                "engine": "fake-audio" }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let cloned = body["jobs"][0]["assets"][0]["asset_id"].as_str().unwrap();
    let d = e
        .client
        .get_value(&format!("/api/assets/{cloned}"))
        .await
        .unwrap();
    assert_eq!(d["parents"][0]["role"], "voice");

    // A character's saved voice is used, and its clips are tagged with the character.
    let r = call(
        "character_save",
        json!({ "name": "Nova", "voice": { "description": "bright and quick", "delivery": "upbeat" } }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let r = call(
        "speech_generate",
        json!({ "text": "I'm Nova.", "character": "nova", "engine": "fake-audio" }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let j = job(&e.client, body["jobs"][0]["job_id"].as_str().unwrap()).await;
    assert_eq!(j["params"]["voice_description"], "bright and quick");
    assert_eq!(j["params"]["delivery"], "upbeat");
    let tagged = e
        .client
        .get_value("/api/assets?tag=character:nova")
        .await
        .unwrap();
    assert_eq!(tagged["assets"].as_array().unwrap().len(), 1, "{tagged}");

    // Music: stereo, the requested length, instrumental without lyrics.
    let r = call(
        "music_generate",
        json!({ "prompt": "warm lo-fi beat", "duration_s": 4, "bpm": 90, "engine": "fake-audio" }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let m = &body["jobs"][0]["assets"][0];
    assert_eq!(m["channels"], 2);
    assert!((m["duration_s"].as_f64().unwrap() - 4.0).abs() < 0.1, "{m}");
    let j = job(&e.client, body["jobs"][0]["job_id"].as_str().unwrap()).await;
    assert_eq!(j["params"]["instrumental"], true);

    // Clear errors.
    for (tool, a) in [
        (
            "speech_generate",
            json!({ "text": "x", "voice": "nobody", "engine": "fake-audio" }),
        ),
        (
            "speech_generate",
            json!({ "text": "x", "voice": "ryan", "voice_description": "y", "engine": "fake-audio" }),
        ),
        (
            "speech_generate",
            json!({ "text": " ", "engine": "fake-audio" }),
        ),
        (
            "music_generate",
            json!({ "prompt": "x", "duration_s": 600, "engine": "fake-audio" }),
        ),
        (
            "audio_transcribe",
            json!({ "audio": "a_missing", "engine": "fake-audio" }),
        ),
        // An image is not something to transcribe.
        (
            "speech_generate",
            json!({ "text": "x", "voice_sample": "/nonexistent.wav", "engine": "fake-audio" }),
        ),
    ] {
        let r = call(tool, a.clone()).await;
        assert_eq!(
            r.is_error,
            Some(true),
            "{tool} {a} should fail: {:?}",
            text_of(&r)
        );
    }
    let r = call(
        "image_generate",
        json!({ "prompt": "x", "engine": "fake", "params": { "steps": 1, "step_delay": 0.0 } }),
    )
    .await;
    let img = text_of(&r)["jobs"][0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = call(
        "audio_transcribe",
        json!({ "audio": img, "engine": "fake-audio" }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(format!("{:?}", r.content).contains("audio or video"));

    // A clip made to a soundtrack: the still speaks the line. The clip covers the audio
    // (snapped down to the engine's 8n+1 frames) and keeps it as its sound.
    let speech_len = e
        .client
        .get_value(&format!("/api/assets/{speech}"))
        .await
        .unwrap()["duration_s"]
        .as_f64()
        .unwrap();
    let r = call(
        "video_generate",
        json!({ "prompt": "she talks to the camera", "image": img, "soundtrack": speech,
                "engine": "fake-video" }),
    )
    .await;
    let body = text_of(&r);
    let first = &body["jobs"][0];
    assert_eq!(first["status"], "succeeded", "{body}");
    let v = &first["assets"][0];
    assert_eq!(v["has_audio"], true, "{v}");
    let frames = ((speech_len * 24.0 - 1.0) / 8.0).floor() * 8.0 + 1.0;
    assert!(
        (v["duration_s"].as_f64().unwrap() - frames / 24.0).abs() < 0.05,
        "{v} vs {speech_len}"
    );
    assert_eq!(first["soundtrack_in_s"], 0.0);
    assert!((first["soundtrack_out_s"].as_f64().unwrap() - frames / 24.0).abs() < 0.002);
    assert!(
        first.get("soundtrack_note").is_none(),
        "the whole line fits: {first}"
    );
    let d = e
        .client
        .get_value(&format!("/api/assets/{}", v["asset_id"].as_str().unwrap()))
        .await
        .unwrap();
    let roles: Vec<&str> = d["parents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["role"].as_str().unwrap())
        .collect();
    assert!(
        roles.contains(&"init") && roles.contains(&"soundtrack"),
        "{roles:?}"
    );

    // Audio longer than the longest clip: the clip covers the start, and the result says
    // where to continue.
    let r = call(
        "music_generate",
        json!({ "prompt": "a long tone", "engine": "fake-audio", "duration_s": 14.0 }),
    )
    .await;
    let long = text_of(&r)["jobs"][0]["assets"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = call(
        "video_generate",
        json!({ "prompt": "dancing", "soundtrack": long, "soundtrack_in_s": 1.5,
                "engine": "fake-video", "aspect": "16:9" }),
    )
    .await;
    let body = text_of(&r);
    let first = &body["jobs"][0];
    assert_eq!(first["status"], "succeeded", "{body}");
    assert_eq!(first["soundtrack_in_s"], 1.5);
    let out = first["soundtrack_out_s"].as_f64().unwrap();
    assert!((out - (1.5 + 257.0 / 24.0)).abs() < 0.002, "{first}");
    assert!(
        first["soundtrack_note"]
            .as_str()
            .unwrap()
            .contains(&format!("soundtrack_in_s={out}")),
        "{first}"
    );

    // The next clip continues the shot (from the first clip's last frame) and the audio.
    let first_clip = first["assets"][0]["asset_id"].as_str().unwrap().to_string();
    let r = call(
        "video_generate",
        json!({ "prompt": "dancing", "image": first_clip, "soundtrack": long,
                "soundtrack_in_s": out, "engine": "fake-video" }),
    )
    .await;
    let body = text_of(&r);
    let next = &body["jobs"][0];
    assert_eq!(next["status"], "succeeded", "{body}");
    assert!(next.get("soundtrack_note").is_none(), "{next}");
    assert_eq!(next["assets"][0]["width"], first["assets"][0]["width"]);

    // Mistakes are explained.
    for (a, want) in [
        (
            json!({ "prompt": "x", "soundtrack": speech, "soundtrack_in_s": 99.0 }),
            "outside the soundtrack",
        ),
        (
            json!({ "prompt": "x", "soundtrack": speech, "duration_s": 60.0 }),
            "longer than the soundtrack",
        ),
        (
            json!({ "prompt": "x", "soundtrack": img }),
            "audio or video as soundtrack",
        ),
    ] {
        let mut a = a;
        a["engine"] = json!("fake-video");
        let r = call("video_generate", a.clone()).await;
        assert_eq!(r.is_error, Some(true), "{a} should fail");
        assert!(
            format!("{:?}", r.content).contains(want),
            "{a}: {:?}",
            r.content
        );
    }

    // Lip-sync an existing video to new audio: the result is as long as the audio, has
    // it as its sound, and says when the video was longer.
    let r = call(
        "video_lipsync",
        json!({ "video": first_clip, "audio": speech, "engine": "fake-video" }),
    )
    .await;
    let body = text_of(&r);
    let dub = &body["jobs"][0];
    assert_eq!(dub["status"], "succeeded", "{body}");
    let v = &dub["assets"][0];
    assert_eq!(v["has_audio"], true, "{v}");
    assert_eq!(v["width"], first["assets"][0]["width"]);
    let frames = (speech_len * 24.0 + 1e-6).floor();
    assert!(
        (v["duration_s"].as_f64().unwrap() - frames / 24.0).abs() < 0.06,
        "{v} vs {speech_len}"
    );
    assert_eq!(dub["audio_in_s"], 0.0);
    assert!(
        dub["lipsync_note"].as_str().unwrap().contains("the first"),
        "{dub}"
    );
    let d = e
        .client
        .get_value(&format!("/api/assets/{}", v["asset_id"].as_str().unwrap()))
        .await
        .unwrap();
    let roles: Vec<&str> = d["parents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["role"].as_str().unwrap())
        .collect();
    assert!(
        roles.contains(&"init") && roles.contains(&"soundtrack"),
        "{roles:?}"
    );

    // Audio longer than the video: the video loops to cover it.
    let r = call(
        "video_lipsync",
        json!({ "video": first_clip, "audio": long, "audio_in_s": 1.0, "audio_out_s": 13.5,
                "engine": "fake-video" }),
    )
    .await;
    let body = text_of(&r);
    let dub = &body["jobs"][0];
    assert_eq!(dub["status"], "succeeded", "{body}");
    assert!(
        (dub["assets"][0]["duration_s"].as_f64().unwrap() - 12.5).abs() < 0.06,
        "{dub}"
    );
    assert_eq!(dub["audio_out_s"], 13.5);
    assert!(
        dub["lipsync_note"]
            .as_str()
            .unwrap()
            .contains("forward and then backward"),
        "{dub}"
    );

    for (a, want) in [
        (
            json!({ "video": img, "audio": speech }),
            "video.lipsync takes video as init",
        ),
        (
            json!({ "video": first_clip, "audio": speech, "audio_out_s": 99.0 }),
            "past the end of the audio",
        ),
        (
            json!({ "video": first_clip, "audio": speech, "audio_in_s": 99.0 }),
            "outside the audio",
        ),
    ] {
        let mut a = a;
        a["engine"] = json!("fake-video");
        let r = call("video_lipsync", a.clone()).await;
        assert_eq!(r.is_error, Some(true), "{a} should fail");
        assert!(
            format!("{:?}", r.content).contains(want),
            "{a}: {:?}",
            r.content
        );
    }
}

/// A small scene: a block that slides right for a second, then rests for half a second.
const MOTION_SCENE: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><style>
  html, body { margin: 0; width: 640px; height: 360px; overflow: hidden; background: #101820; }
  .scene { position: absolute; inset: 0; }
  #box { position: absolute; left: 40px; top: 140px; width: 80px; height: 80px; background: #f2aa4c; }
  h1 { position: absolute; left: 40px; top: 30px; margin: 0; font: 600 40px sans-serif; color: #fff; }
</style></head><body>
<div class="scene" id="one"><h1>Sliding block</h1><div id="box"></div></div>
<script>
  K.film(1500, () => {
    const words = K.split("#one h1");
    K.scene("#one", 0, 1500, (u) => {
      K.rise(words, u, 0, { dur: 300 });
      K.set(K.$("#box"), { x: K.lerp(0, 440, K.p(u, 0, 1000)) });
    });
  });
</script></body></html>"##;

/// The example film that uses every ready-made block draws in each frame shape without a
/// script error or a missing file, and a block's mistakes are reported in words.
#[tokio::test(flavor = "multi_thread")]
async fn ready_made_blocks() {
    if kinokiln::motion::chrome::find(None).is_none() {
        eprintln!("skipped: no Chrome, Chromium, Edge or Brave to render with");
        return;
    }
    let e = env().await;
    let example = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.claude/skills/kinokiln-motion/example/blocks.html");
    let page = std::fs::read_to_string(&example).unwrap();
    let still = |scene: std::path::PathBuf, w: u32, h: u32, at: Value| {
        let client = &e.client;
        async move {
            client
                .post_value(
                    "/api/motion/stills",
                    &json!({ "scene": scene, "times_s": at, "width": w, "height": h }),
                )
                .await
        }
    };
    let every = json!([2.5, 4.0, 6.5, 10.0, 13.0, 16.0, 19.8, 22.5, 29.5]);
    for (w, h) in [(1280, 720), (720, 1280), (720, 720)] {
        let v = still(example.clone(), w, h, every.clone()).await.unwrap();
        assert_eq!(v["duration_s"], 30.0, "{w}x{h}: {}", v["warnings"]);
        assert_eq!(v["warnings"], json!([]), "{w}x{h}");
    }
    // A look of one's own, and one block that differs from the film's.
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("own.html");
    let changed = page
        .replace(
            "B.theme(q.get",
            "B.theme({ bg: \"#fff0f5\", font: \"Futura\" }, q.get",
        )
        .replace(
            "value: 68",
            "value: 68, look: { accent: \"#7c3aed\", round: 0 }",
        );
    std::fs::write(&own, changed).unwrap();
    let v = still(own, 640, 360, every).await.unwrap();
    assert_eq!(v["warnings"], json!([]));
    for (from, to, want) in [
        (
            "value: 68",
            "value: 68, look: { colour: 1 }",
            "no \"colour\"",
        ),
        ("value: 68", "value: 168", "0 to 100"),
        ("value: 3.1", "value: -3.1", "0 or more"),
        ("|| \"ink\"", "|| \"inky\"", "there are ink, paper"),
        (
            "content: \"#app\"",
            "content: \"#nope\"",
            "nothing matches #nope",
        ),
    ] {
        assert!(page.contains(from), "{from}");
        let scene = dir.path().join("scene.html");
        std::fs::write(&scene, page.replace(from, to)).unwrap();
        let err = still(scene, 640, 360, json!([1.0])).await.unwrap_err();
        assert!(format!("{err:#}").contains(want), "{from}: {err:#}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn motion_end_to_end() {
    if kinokiln::motion::chrome::find(None).is_none() {
        eprintln!("skipped: no Chrome, Chromium, Edge or Brave to render with");
        return;
    }
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 22);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let call = |a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new("video_motion").with_arguments(args(a)))
                .await
                .unwrap()
        }
    };
    let dir = tempfile::tempdir().unwrap();
    // A folder name that needs escaping in a file URL.
    let folder = dir.path().join("my film #1");
    std::fs::create_dir_all(&folder).unwrap();
    let scene = folder.join("scene.html");
    std::fs::write(&scene, MOTION_SCENE).unwrap();
    let size = json!({ "scene": scene, "width": 640, "height": 360 });
    let with = |extra: Value| {
        let mut v = size.clone();
        v.as_object_mut().unwrap().extend(args(extra));
        v
    };

    // Stills: a sheet at once, nothing in the library. Times past the end are the end.
    let r = call(with(json!({ "stills_at": [0.0, 0.5, 9.0] }))).await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let body = text_of(&r);
    assert_eq!(body["duration_s"], 1.5, "{body}");
    assert_eq!(body["times_s"], json!([0.0, 0.5, 1.499]), "{body}");
    assert_eq!(body["warnings"], json!([]), "{body}");
    assert!(body.get("jpeg_base64").is_none());
    assert_eq!(images_of(&r), 1);
    let lib = e.client.get_value("/api/assets").await.unwrap();
    assert_eq!(lib["assets"].as_array().unwrap().len(), 0, "{lib}");

    // The render: a silent H.264 video of the film's length, in the library.
    let r = call(with(json!({ "title": "Sliding block", "wait_s": 120 }))).await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let a = &body["jobs"][0]["assets"][0];
    assert_eq!(a["kind"], "video", "{body}");
    assert_eq!(
        (a["width"].as_u64(), a["height"].as_u64()),
        (Some(640), Some(360))
    );
    assert_eq!(a["duration_s"], 1.5, "{body}");
    assert_eq!(a["has_audio"], false, "{body}");
    assert_eq!(a["commercial_ok"], true, "{body}");
    // 45 frames; in the last 15 nothing moves, so they are captured twice, not six times.
    assert_eq!(a["motion"]["frames"], 45, "{body}");
    assert_eq!(a["motion"]["still_frames"], 15, "{body}");
    assert!(a.get("warnings").is_none(), "{body}");
    let id = a["asset_id"].as_str().unwrap();
    let detail = e
        .client
        .get_value(&format!("/api/assets/{id}"))
        .await
        .unwrap();
    assert_eq!(detail["title"], "Sliding block", "{detail}");
    assert_eq!(detail["origin"], "motion", "{detail}");

    // The block moves: frames a third of a second apart differ, and motion blur smears it
    // (the sharp render has only the two flat colours along the block's row).
    let frame = |path: String, t: f64| {
        kinokiln::video::frame_at(std::path::Path::new(&path), t)
            .unwrap()
            .to_rgb8()
    };
    let path = a["path"].as_str().unwrap().to_string();
    let (early, mid) = (frame(path.clone(), 0.2), frame(path.clone(), 0.5));
    assert_ne!(early.as_raw(), mid.as_raw());
    let mixed = |img: &image::RgbImage| {
        (0..640)
            .filter(|x| {
                let r = img.get_pixel(*x, 180)[0];
                (60..200).contains(&r)
            })
            .count()
    };
    let r = call(with(
        json!({ "motion_blur": 0, "from_s": 0.4, "to_s": 0.6, "wait_s": 120 }),
    ))
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let part = &body["jobs"][0]["assets"][0];
    assert_eq!(part["motion"]["frames"], 6, "{body}");
    let sharp = frame(part["path"].as_str().unwrap().to_string(), 0.1);
    assert!(
        mixed(&mid) > mixed(&sharp) + 4,
        "{} vs {}",
        mixed(&mid),
        mixed(&sharp)
    );

    // A draft is half the size.
    let r = call(with(json!({ "draft": true, "to_s": 0.5, "wait_s": 120 }))).await;
    let body = text_of(&r);
    let draft = &body["jobs"][0]["assets"][0];
    assert_eq!(
        (draft["width"].as_u64(), draft["height"].as_u64()),
        (Some(320), Some(180)),
        "{body}"
    );

    // Mistakes come back at once, in words.
    let r = call(json!({ "scene": folder.join("missing.html") })).await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text_of(&r).to_string().contains("does not exist"),
        "{:?}",
        text_of(&r)
    );

    // A scene whose script throws fails with the script's own error, and one that reports
    // a missing file still renders, with a warning.
    let broken = folder.join("broken.html");
    std::fs::write(
        &broken,
        MOTION_SCENE.replace("K.split(\"#one h1\")", "K.split(nowhere)"),
    )
    .unwrap();
    let r = call(json!({ "scene": broken, "width": 640, "height": 360, "stills_at": [0.2] })).await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text_of(&r).to_string().contains("nowhere is not defined"),
        "{:?}",
        text_of(&r)
    );

    let lacking = folder.join("lacking.html");
    std::fs::write(
        &lacking,
        MOTION_SCENE.replace("<div id=\"box\">", "<img src=\"logo.png\"><div id=\"box\">"),
    )
    .unwrap();
    let r =
        call(json!({ "scene": lacking, "width": 640, "height": 360, "stills_at": [0.2] })).await;
    let body = text_of(&r);
    assert_ne!(r.is_error, Some(true), "{body}");
    assert!(body["warnings"].to_string().contains("logo.png"), "{body}");

    // Nothing is left running or lying around.
    let left: Vec<_> = std::fs::read_dir(e.paths.tmp())
        .map(|d| d.flatten().map(|f| f.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");

    client.cancel().await.unwrap();
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn assemble_end_to_end() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let call = |name: &'static str, a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap()
        }
    };
    let made = |r: CallToolResult| {
        let body = text_of(&r);
        assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
        body["jobs"][0]["assets"][0]["asset_id"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // Ingredients: a clip with sound, a still, a voice-over and music.
    let clip = made(
        call(
            "video_generate",
            json!({ "prompt": "a paper boat", "engine": "fake-video", "aspect": "16:9",
                    "duration_s": 2.0, "audio": true }),
        )
        .await,
    );
    let still = made(
        call(
            "image_generate",
            json!({ "prompt": "a lighthouse", "engine": "fake", "width": 320, "height": 192,
                    "params": { "steps": 2, "step_delay": 0.0 } }),
        )
        .await,
    );
    let voice = made(
        call(
            "speech_generate",
            json!({ "text": "One two three.", "voice": "ryan", "engine": "fake-audio" }),
        )
        .await,
    );
    let music = made(
        call(
            "music_generate",
            json!({ "prompt": "lo-fi", "duration_s": 4, "engine": "fake-audio" }),
        )
        .await,
    );

    // Assemble: the voice-over is transcribed for the captions on the way.
    let r = call(
        "video_assemble",
        json!({
            "title": "Test edit",
            "timeline": {
                "aspect": "9:16", "resolution": 360, "fps": 24,
                "clips": [
                    { "asset": clip, "fit": "blur" },
                    { "asset": still, "duration_s": 1.5, "transition": "dissolve" },
                    { "color": "#203040", "duration_s": 1.0, "transition": "fade" }
                ],
                "audio": [ { "asset": voice, "start_s": 0.2 }, { "asset": music, "loop": true } ],
                "captions": { "style": "bold" },
                "texts": [ { "text": "HELLO", "position": "top", "end_s": 1.0 } ]
            },
            "wait_s": 120
        }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{:?}", text_of(&r));
    let body = text_of(&r);
    let first = &body["jobs"][0];
    assert_eq!(first["status"], "succeeded", "{body}");
    let a = &first["assets"][0];
    assert_eq!(a["kind"], "video");
    assert_eq!(
        (a["width"].as_u64(), a["height"].as_u64()),
        (Some(360), Some(640))
    );
    // 2.04 s clip + 1.5 s still - 0.5 dissolve + 1 s card - 0.5 fade.
    let d = a["duration_s"].as_f64().unwrap();
    assert!((d - 3.54).abs() < 0.1, "{a}");
    assert_eq!(a["has_audio"], true);
    assert!(a["captions"]["count"].as_u64().unwrap() >= 1, "{a}");
    assert!(a["timeline"]["clips"].as_array().unwrap().len() == 3);
    let lufs = a["loudness_lufs"].as_f64().unwrap();
    assert!(
        (lufs + 14.0).abs() < 2.0,
        "normalised to about -14 LUFS: {lufs}"
    );
    assert_eq!(images_of(&r), 1, "a contact sheet");
    let out = a["asset_id"].as_str().unwrap().to_string();

    let j = job(&e.client, first["job_id"].as_str().unwrap()).await;
    assert_eq!(j["params"]["transcribe_jobs"].as_array().unwrap().len(), 1);
    let tj = j["params"]["transcribe_jobs"][0].as_str().unwrap();
    assert_eq!(job(&e.client, tj).await["status"], "succeeded");

    let detail = e
        .client
        .get_value(&format!("/api/assets/{out}"))
        .await
        .unwrap();
    assert_eq!(detail["title"], "Test edit");
    let prompt = detail["prompt"].as_str().unwrap_or_default();
    assert!(
        prompt.starts_with("Edit of 3 clips, voice-over, music, captions"),
        "{detail}"
    );
    let roles: Vec<String> = detail["parents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["role"].as_str().unwrap().to_string())
        .collect();
    for want in ["clip", "voice", "music"] {
        assert!(roles.contains(&want.to_string()), "{roles:?}");
    }

    // Frames at chosen times, to check a cut.
    let r = call(
        "assets_get",
        json!({ "asset_id": out, "frames_at": [0.5, 2.2, 3.4] }),
    )
    .await;
    assert_eq!(images_of(&r), 1);
    assert!(
        r.content
            .iter()
            .filter_map(|c| c.as_text())
            .any(|t| t.text.contains("frames on screen at 0.500, 2.167, 3.375 s")),
        "{r:?}"
    );

    // A clip whose own speech plays under the voice-over is flagged.
    let r = call(
        "audio_transcribe",
        json!({ "audio": clip, "engine": "fake-audio" }),
    )
    .await;
    assert_eq!(text_of(&r)["jobs"][0]["status"], "succeeded");
    let r = call(
        "video_assemble",
        json!({ "timeline": { "clips": [ { "asset": clip, "mute": true, "focus": "left" } ],
                              "audio": [ { "asset": voice } ] } }),
    )
    .await;
    let body = text_of(&r);
    let w = body["jobs"][0]["assets"][0]["warnings"].to_string();
    assert!(w.contains("someone speaks in it"), "{body}");

    // A second edit of the same voice reuses its transcript.
    let r = call(
        "video_assemble",
        json!({ "timeline": { "clips": [ { "asset": still, "duration_s": 0.5 } ],
                              "audio": [ { "asset": voice } ], "captions": {} } }),
    )
    .await;
    let body = text_of(&r);
    assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
    let j = job(&e.client, body["jobs"][0]["job_id"].as_str().unwrap()).await;
    assert_eq!(j["params"]["transcribe_jobs"].as_array().unwrap().len(), 0);
    assert!(
        j["params"]["warnings"][0]
            .as_str()
            .unwrap()
            .contains("past the end"),
        "the voice is longer than the picture: {j}"
    );

    // Mistakes come back when submitted.
    let err = |body: Value| {
        let c = e.client.clone();
        async move {
            c.post_value("/api/jobs", &body)
                .await
                .unwrap_err()
                .to_string()
        }
    };
    let tl = |t: Value| json!({ "kind": "video.assemble", "params": { "timeline": t } });
    assert!(
        err(tl(json!({ "clips": [ { "asset": voice } ] })))
            .await
            .contains("put sound in `audio`")
    );
    assert!(
        err(tl(json!({ "clips": [ { "asset": still, "start": 1 } ] })))
            .await
            .contains("unknown field")
    );
    assert!(
        err(tl(
            json!({ "clips": [ { "asset": still }, { "asset": still, "transition": "spin" } ] })
        ))
        .await
        .contains("dissolve")
    );
    assert!(
        err(tl(
            json!({ "clips": [ { "asset": still } ], "captions": {} })
        ))
        .await
        .contains("no speech to caption")
    );
    assert!(err(tl(json!({ "clips": [ { "asset": still } ], "texts": [ { "text": "x", "position": "left" } ] }))).await.contains("position"));
    assert!(
        err(tl(
            json!({ "clips": [ { "asset": still, "focus": "somewhere" } ] })
        ))
        .await
        .contains("focus")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_collects_its_pieces_and_puts_them_away() {
    let e = env().await;
    // Two agents at work at once, each with its own MCP server.
    let mut agents = vec![];
    for _ in 0..2 {
        let (server_io, client_io) = tokio::io::duplex(1 << 20);
        let server = KinokilnMcp::new(e.paths.clone(), false);
        tokio::spawn(async move {
            let running = server.serve(server_io).await.unwrap();
            let _ = running.waiting().await;
        });
        agents.push(().serve(client_io).await.unwrap());
    }
    let call = |agent: usize, name: &'static str, a: Value| {
        let agent = &agents[agent];
        async move {
            let r = agent
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap();
            let body = text_of(&r);
            assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
            let id = &body["jobs"][0]["assets"][0]["asset_id"];
            id.as_str().unwrap().to_string()
        }
    };
    let still = |prompt: &str, project: Option<&str>| {
        json!({ "prompt": prompt, "project": project, "engine": "fake", "width": 320,
                "height": 192, "params": { "steps": 1, "step_delay": 0.0 } })
    };
    let edit = |project: &str, clip: &str| {
        json!({ "project": project, "timeline": { "resolution": 180,
                "clips": [ { "asset": clip, "duration_s": 1.5 } ] } })
    };
    let get = async |path: &str| e.client.get_value(path).await.unwrap();
    let ids = async |query: &str| -> Vec<String> {
        let v = get(&format!("/api/assets?{query}")).await;
        let list = v["assets"].as_array().unwrap().iter();
        list.map(|a| a["id"].as_str().unwrap().to_string())
            .collect()
    };

    // The first piece starts a draft, which shows everything made for it.
    let one_off = call(0, "image_generate", still("a gull", None)).await;
    let used = call(0, "image_generate", still("a boat", Some("Harbour Film"))).await;
    let unused = call(0, "image_generate", still("a pier", Some("harbour-film"))).await;
    let p = get("/api/projects").await["projects"][0].clone();
    assert_eq!(
        (&p["id"], &p["name"]),
        (&json!("harbour-film"), &json!("Harbour Film"))
    );
    assert_eq!((&p["done"], &p["versions"]), (&json!(false), &json!(0)));
    assert_eq!(ids("pieces_of=harbour-film").await, [&*unused, &*used]);
    assert_eq!(ids("finished=true").await.len(), 3, "nothing is hidden yet");

    // It has no timeline to render or patch yet.
    let bare = json!({ "kind": "video.assemble", "params": { "project": "harbour-film" } });
    let err = e.client.post_value("/api/jobs", &bare).await.unwrap_err();
    assert!(err.to_string().contains("has no edit yet"), "{err}");

    // The film puts them away, used or not. The one-off stays.
    let film = call(0, "video_assemble", edit("Harbour Film", &used)).await;
    assert_eq!(get("/api/projects").await["projects"][0]["done"], true);
    assert_eq!(ids("finished=true").await, [&*film, &*one_off]);
    assert_eq!(ids("pieces_of=harbour-film").await.len(), 3);

    // An agent that names the project only at the end: what it made meanwhile goes with it,
    // and not what another agent made at the same time.
    let clip = call(0, "image_generate", still("a tram", None)).await;
    call(0, "image_generate", still("a bus", None)).await;
    let theirs = call(1, "image_generate", still("a logo", None)).await;
    let city = call(0, "video_assemble", edit("City", &clip)).await;
    assert_eq!(
        ids("finished=true").await,
        [&*city, &*theirs, &*film, &*one_off]
    );

    // A request that is refused starts nothing.
    let bad = json!({ "kind": "image.generate", "engine": "nope", "project": "Ghost",
                      "params": { "prompt": "x" } });
    assert!(e.client.post_value("/api/jobs", &bad).await.is_err());
    assert_eq!(
        get("/api/projects").await["projects"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_film_waits_for_its_plan_to_be_approved() {
    let e = env().await;
    let update = async |body: Value| {
        let r = e.client.patch_value("/api/projects/the-ring", &body).await;
        r.map(|v| v["project"]["plan"].clone())
            .map_err(|e| format!("{e:#}"))
    };
    let picture = json!({ "kind": "image.generate", "engine": "fake", "project": "the-ring",
        "wait_s": 30, "params": { "prompt": "x", "width": 320, "height": 192, "steps": 1 } });
    let clip = json!({ "kind": "video.generate", "engine": "fake-video", "project": "the-ring",
        "params": { "prompt": "x", "width": 320, "height": 192, "duration_s": 1 } });
    let film = json!({ "kind": "video.assemble", "params": { "project": "the-ring",
        "timeline": { "clips": [{ "color": "#101010", "duration_s": 1 }] } } });
    let post = async |body: &Value| {
        let r = e.client.post_value("/api/jobs", body).await;
        r.map(|_| ()).map_err(|e| format!("{e:#}"))
    };

    let shots = json!([{ "seconds": 3, "picture": "A ring on a table", "says": "It was hers." }]);
    let plan = json!({ "idea": "A ring comes back.", "shots": shots });
    let both = update(json!({ "plan": plan, "approve": true })).await;
    assert!(both.unwrap_err().contains("show it to the person"));
    let saved = update(json!({ "plan": plan })).await.unwrap();
    assert_eq!(saved["status"], "waiting");
    assert_eq!(saved["seconds"], 3.0);

    // Only samples, and only a few.
    for body in [&clip, &film] {
        let no = post(body).await.unwrap_err();
        assert!(no.contains("waiting for the person's approval"), "{no}");
    }
    let one_off = json!({ "kind": "video.generate", "engine": "fake-video",
        "params": { "prompt": "x", "width": 320, "height": 192, "duration_s": 1 } });
    post(&one_off).await.unwrap();
    for _ in 0..8 {
        post(&picture).await.unwrap();
    }
    assert!(post(&picture).await.unwrap_err().contains("8 sample"));

    // Changes asked for, made, and approved as they were read.
    let asked = update(json!({ "ask": "Say it softer" })).await.unwrap();
    assert_eq!(
        (&asked["status"], &asked["asked"]),
        (&json!("changes"), &json!("Say it softer"))
    );
    assert!(post(&clip).await.unwrap_err().contains("Say it softer"));
    let says = |v: &str| {
        json!({ "plan_patch":
        [{ "op": "replace", "path": "/shots/0/says", "value": v }] })
    };
    let next = update(says("Once, it was hers.")).await.unwrap();
    assert_eq!(next["status"], "waiting");
    let old = json!({ "approve": true, "seen": saved["written_at"] });
    assert!(update(old).await.unwrap_err().contains("just changed"));
    let yes = json!({ "approve": true, "seen": next["written_at"] });
    let approved = update(yes).await.unwrap();
    assert_eq!(approved["status"], "approved");
    assert_eq!(
        approved["progress"][0]["made"], 0,
        "samples are not progress"
    );
    post(&clip).await.unwrap();
    post(&film).await.unwrap();

    // An estimate is a detail; new words need a new yes.
    let detail = json!({ "plan_patch": [{ "op": "add", "path": "/minutes", "value": 5 }] });
    assert_eq!(update(detail).await.unwrap()["status"], "approved");
    let bad = update(json!({ "plan_patch": [{ "op": "remove", "path": "/shots/0" }] })).await;
    assert!(bad.unwrap_err().contains("needs its shots"));
    assert_eq!(update(says("Hers.")).await.unwrap()["status"], "waiting");
    assert!(post(&film).await.is_err());
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_is_studied_shot_by_shot() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 22);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let study = async |video: &str| {
        let a = args(json!({ "video": video, "wait_s": 60 }));
        let call = CallToolRequestParams::new("video_study").with_arguments(a);
        client.call_tool(call).await.unwrap()
    };
    // A card, something moving, a card: cuts at 1 s and 2.5 s.
    let clip = e.paths.tmp().join("reel.mp4");
    std::fs::create_dir_all(e.paths.tmp()).unwrap();
    let graph = "color=red:s=180x320:r=30:d=1[a];testsrc2=s=180x320:r=30:d=1.5[b];\
                 color=blue:s=180x320:r=30:d=1[c];[a][b][c]concat=n=3:v=1:a=0,format=yuv420p";
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", graph])
        .args(["-f", "lavfi", "-i", "sine=d=3.5", "-shortest"])
        .arg(&clip)
        .status();
    assert!(made.unwrap().success());

    // Dropped on the page first, as its bytes; the same file is not kept twice.
    let bytes = std::fs::read(&clip).unwrap();
    let info: Value =
        serde_json::from_slice(&std::fs::read(e.paths.daemon_json()).unwrap()).unwrap();
    let base = format!("http://127.0.0.1:{}", info["port"]);
    let up = reqwest::Client::new()
        .post(format!("{base}/api/assets/upload?name=../My%20reel.mp4"))
        .header("origin", &base)
        .body(bytes)
        .send()
        .await
        .unwrap();
    let up: Value = up.json().await.unwrap();
    assert_eq!(up["asset"]["title"], "My reel", "{up}");
    let id = up["asset"]["id"].as_str().unwrap();

    let r = study(clip.to_str().unwrap()).await;
    let v = text_of(&r);
    assert_eq!(v["asset_id"], id, "{v}");
    let shots = v["shots"].as_array().unwrap();
    assert_eq!(shots.len(), 3, "{v}");
    let near = |x: &Value, y: f64| (x.as_f64().unwrap() - y).abs() < 0.05;
    assert!(
        near(&shots[1]["at_s"], 1.0) && near(&shots[2]["at_s"], 2.5),
        "{v}"
    );
    assert_eq!(shots[0]["movement"], "still");
    assert_ne!(shots[1]["movement"], "still");
    assert_eq!(v["pace"]["cuts_in_first_3_s"], 2);
    let pictures = r.content.iter().filter(|c| c.as_image().is_some()).count();
    assert_eq!(pictures, 1, "one sheet of nine frames");
    // Asked again, it is known.
    let jobs = e.client.get_value("/api/jobs").await.unwrap()["jobs"].clone();
    assert_eq!(text_of(&study(id).await), v);
    let after = e.client.get_value("/api/jobs").await.unwrap()["jobs"].clone();
    assert_eq!(
        jobs.as_array().unwrap().len(),
        after.as_array().unwrap().len()
    );

    for no in ["http://localhost/x", "file:///etc/hosts"] {
        assert_eq!(study(no).await.is_error, Some(true), "{no}");
    }
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn drafts_end_to_end() {
    let e = env().await;
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KinokilnMcp::new(e.paths.clone(), false);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.unwrap();
    let call = |name: &'static str, a: Value| {
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args(a)))
                .await
                .unwrap()
        }
    };
    let made = |r: CallToolResult| {
        let body = text_of(&r);
        assert_eq!(body["jobs"][0]["status"], "succeeded", "{body}");
        body["jobs"][0].clone()
    };
    let still = |prompt: &'static str| {
        let call = &call;
        async move {
            let job = made(
                call(
                    "image_generate",
                    json!({ "prompt": prompt, "engine": "fake", "width": 320, "height": 192,
                            "params": { "steps": 1, "step_delay": 0.0 } }),
                )
                .await,
            );
            job["assets"][0]["asset_id"].as_str().unwrap().to_string()
        }
    };
    let (a, b, c) = (
        still("a boat").await,
        still("a lighthouse").await,
        still("a gull").await,
    );

    // No projects yet.
    let r = call("projects_list", json!({})).await;
    assert!(
        text_of(&r)["note"]
            .as_str()
            .unwrap()
            .contains("No projects yet")
    );

    // Start a draft with a whole timeline: version 1, tagged with the project.
    let v1 = made(
        call(
            "video_assemble",
            json!({ "project": "Harbour Ad", "title": "Harbour",
                    "timeline": { "aspect": "16:9", "resolution": 180,
                                  "clips": [ { "asset": a, "duration_s": 1.0 },
                                             { "asset": b, "duration_s": 1.0 } ] } }),
        )
        .await,
    );
    assert_eq!(v1["project"], "harbour-ad");
    assert_eq!(v1["project_version"], 1);
    let v1_asset = v1["assets"][0]["asset_id"].as_str().unwrap().to_string();
    let d = e
        .client
        .get_value(&format!("/api/assets/{v1_asset}"))
        .await
        .unwrap();
    assert_eq!(d["title"], "Harbour v1");
    assert_eq!(d["project"], "harbour-ad");
    assert!(
        d["tags"]
            .as_array()
            .unwrap()
            .contains(&json!("project:harbour-ad"))
    );

    // Revise it with a patch (by name or id): swap a clip, add one and a title.
    let v2 = made(
        call(
            "video_assemble",
            json!({ "project": "harbour-ad", "patch": [
                { "op": "replace", "path": "/clips/1/asset", "value": c },
                { "op": "add", "path": "/clips/-", "value": { "color": "black", "duration_s": 0.5 } },
                { "op": "add", "path": "/texts", "value": [ { "text": "SALE" } ] }
            ] }),
        )
        .await,
    );
    assert_eq!(v2["project_version"], 2);
    assert!((v2["assets"][0]["duration_s"].as_f64().unwrap() - 2.5).abs() < 0.1);

    // The saved timeline and history; nulls are left out.
    let r = call("projects_list", json!({ "id": "Harbour Ad" })).await;
    let p = &text_of(&r)["project"];
    assert_eq!(p["timeline"]["clips"][1]["asset"], json!(c));
    assert_eq!(p["timeline"]["texts"][0]["text"], "SALE");
    assert!(p["timeline"]["clips"][0].get("fit").is_none(), "{p}");
    assert_eq!(p["history"].as_array().unwrap().len(), 2);
    assert_eq!(p["history"][0]["asset_id"], json!(v1_asset));
    assert_eq!(p["history"][1]["status"], "succeeded");
    assert_eq!(p["changed_since_render"], false);
    assert_eq!(images_of(&r), 1, "the latest render's contact sheet");

    // A bad patch changes nothing and says which operation failed.
    let r = call(
        "video_assemble",
        json!({ "project": "harbour-ad", "patch": [
            { "op": "remove", "path": "/texts/0" },
            { "op": "replace", "path": "/clips/7/asset", "value": a } ] }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(format!("{:?}", r.content).contains("operation 2 failed"));
    // A patch that breaks the timeline is refused before anything is saved.
    let r = call(
        "video_assemble",
        json!({ "project": "harbour-ad", "patch": [
            { "op": "replace", "path": "/clips/0/asset", "value": "a_missing" } ] }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    let r = call(
        "projects_list",
        json!({ "id": "harbour-ad", "preview": false }),
    )
    .await;
    assert_eq!(text_of(&r)["project"]["versions"], 2);

    // Put version 1 back and render it again as version 3.
    let r = call(
        "project_update",
        json!({ "id": "harbour-ad", "revert_to": 1, "notes": "client prefers v1" }),
    )
    .await;
    let p = &text_of(&r)["project"];
    assert_eq!(p["changed_since_render"], true);
    assert_eq!(p["timeline"]["clips"][1]["asset"], json!(b));
    let v3 = made(call("video_assemble", json!({ "project": "harbour-ad" })).await);
    assert_eq!(v3["project_version"], 3);
    assert!((v3["assets"][0]["duration_s"].as_f64().unwrap() - 2.0).abs() < 0.1);

    // Listing, mistakes, deleting.
    let r = call("projects_list", json!({})).await;
    let list = text_of(&r);
    assert_eq!(list["projects"][0]["versions"], 3);
    assert_eq!(list["projects"][0]["notes"], "client prefers v1");
    for (a, want) in [
        (
            json!({ "project": "nope", "patch": [] }),
            "no project \\\"nope\\\" yet",
        ),
        (json!({ "patch": [] }), "needs a timeline"),
        (
            json!({ "project": "harbour-ad", "patch": { "op": "x" } }),
            "expected a sequence",
        ),
    ] {
        let r = call("video_assemble", a.clone()).await;
        assert_eq!(r.is_error, Some(true), "{a}");
        assert!(
            format!("{:?}", r.content).contains(want),
            "{a}: {:?}",
            r.content
        );
    }
    let r = call(
        "project_update",
        json!({ "id": "harbour-ad", "revert_to": 9 }),
    )
    .await;
    assert!(format!("{:?}", r.content).contains("no version 9"));
    let r = call(
        "project_update",
        json!({ "id": "harbour-ad", "delete": true }),
    )
    .await;
    assert_eq!(text_of(&r)["deleted"], "harbour-ad");
    let r = call("projects_list", json!({ "id": "harbour-ad" })).await;
    assert_eq!(r.is_error, Some(true));
    // The renders stay in the library.
    assert!(
        e.client
            .get_value(&format!("/api/assets/{v1_asset}"))
            .await
            .is_ok()
    );
}

/// The real program in the background: a hangup must not end it, a termination must end it
/// cleanly.
#[tokio::test]
async fn a_background_daemon_survives_a_hangup() {
    let home = tempfile::tempdir().unwrap();
    // Port 0: any free one.
    std::fs::write(home.path().join("config.toml"), "port = 0\n").unwrap();
    let mut daemon = std::process::Command::new(env!("CARGO_BIN_EXE_kinokiln"))
        .arg("serve")
        .env("KINOKILN_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let running = home.path().join("run/daemon.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !running.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let started = running.exists();
    let pid = daemon.id() as libc::pid_t;
    // SAFETY: signals to our own child, which has not been reaped.
    unsafe { libc::kill(pid, libc::SIGHUP) };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let survived = daemon.try_wait().unwrap().is_none();
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let status = daemon.wait().unwrap();
    assert!(started, "the daemon did not start");
    assert!(survived, "the hangup ended it");
    assert!(status.success());
    assert!(!running.exists(), "it cleaned up after itself");
}
