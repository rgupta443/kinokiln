//! The studio page's chat, end to end: a real daemon and the `fake` image engine, with
//! stand-ins for the model services that play back scripted replies.

use std::collections::VecDeque;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use kinokiln::client::DaemonClient;
use kinokiln::config::Config;
use kinokiln::daemon::{self, DaemonHandle};
use kinokiln::paths::{Paths, repo_root};
use kinokiln::sysmem;
use serde_json::{Value, json};

const KEY: &str = "sk-test-very-secret";

/// A model service. Each request takes the next scripted reply: the events to stream.
#[derive(Default)]
struct Service {
    replies: Mutex<VecDeque<Vec<Value>>>,
    requests: Mutex<Vec<(String, HeaderMap, Value)>>,
}

impl Service {
    async fn start(replies: Vec<Vec<Value>>) -> (Arc<Self>, String) {
        let s = Arc::new(Service {
            replies: Mutex::new(replies.into()),
            requests: Mutex::default(),
        });
        let app = Router::new().fallback(answer).with_state(s.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (s, url)
    }

    fn request(&self, i: usize) -> Value {
        self.requests.lock().unwrap()[i].2.clone()
    }
}

async fn answer(
    State(s): State<Arc<Service>>,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> Response {
    let given = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    if given("x-api-key") != KEY && given("authorization") != format!("Bearer {KEY}") {
        let e = json!({ "type": "error", "error": { "type": "authentication_error", "message": "no" } });
        return (StatusCode::UNAUTHORIZED, Json(e)).into_response();
    }
    if uri.path().ends_with("/models") {
        let m = json!({ "id": "gpt-9-test", "type": "model", "display_name": "T", "created": 1,
            "created_at": "2026-01-01T00:00:00Z" });
        return Json(json!({ "data": [m], "has_more": false, "first_id": null, "last_id": null }))
            .into_response();
    }
    let body = serde_json::from_str(&body).unwrap();
    let mut requests = s.requests.lock().unwrap();
    requests.push((uri.path().to_string(), headers, body));
    let reply = s
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("a scripted reply");
    let sse: String = reply
        .iter()
        .map(|e| match e["type"].as_str() {
            Some(t) => format!("event: {t}\ndata: {e}\n\n"),
            None => format!("data: {e}\n\n"),
        })
        .collect();
    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
}

struct Env {
    _home: tempfile::TempDir,
    paths: Paths,
    daemon: DaemonHandle,
    client: DaemonClient,
}

async fn env() -> Env {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path(), repo_root());
    let cfg = Config {
        port: 0,
        cancel_grace_s: 2,
        ..Config::default()
    };
    let daemon = daemon::start_with(paths.clone(), cfg, Arc::new(sysmem::Os))
        .await
        .unwrap();
    let client = DaemonClient::connect(&paths, false).await.unwrap();
    Env {
        _home: home,
        paths,
        daemon,
        client,
    }
}

impl Env {
    async fn connect(&self, provider: &str, url: &str, more: Value) -> Value {
        let mut body = json!({ "provider": provider, "key": KEY, "base_url": url });
        let more = more.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(more);
        self.client
            .post_value("/api/chat/settings", &body)
            .await
            .unwrap()
    }

    async fn say(&self, text: &str) -> String {
        let r = self
            .client
            .post_value("/api/chats", &json!({ "text": text }))
            .await
            .unwrap();
        r["chat"]["id"].as_str().unwrap().to_string()
    }

    fn saved(&self, id: &str) -> Value {
        let path = self.paths.chats().join(format!("{id}.json"));
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    async fn running(&self, id: &str) -> bool {
        let list = self.client.get_value("/api/chats").await.unwrap();
        let chats = list["chats"].as_array().unwrap();
        chats.iter().find(|c| c["id"] == id).unwrap()["running"] == true
    }

    /// The chat once its message has been answered.
    async fn finished(&self, id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.running(id).await {
            assert!(Instant::now() < deadline, "still going: {}", self.saved(id));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The file is written just after the chat is marked finished.
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.saved(id)
    }
}

fn piece(delta: Value, finish: Value) -> Value {
    json!({ "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
}

fn picture(steps: u32, delay: f64) -> String {
    json!({ "prompt": "a fox", "engine": "fake", "width": 320, "height": 192, "steps": steps,
        "params": { "step_delay": delay } })
    .to_string()
}

fn calls_picture(args: String) -> Vec<Value> {
    let call = json!({ "index": 0, "id": "call_1", "type": "function",
        "function": { "name": "image_generate", "arguments": args } });
    vec![
        piece(json!({ "content": "On it." }), Value::Null),
        piece(json!({ "tool_calls": [call] }), Value::Null),
        piece(json!({}), json!("tool_calls")),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_model_makes_a_picture() {
    let e = env().await;
    let (service, url) = Service::start(vec![
        calls_picture(picture(2, 0.0)),
        vec![
            piece(json!({ "content": "Here is " }), Value::Null),
            piece(json!({ "content": "your fox." }), json!("stop")),
            json!({ "choices": [], "usage": { "prompt_tokens": 100, "completion_tokens": 9 } }),
        ],
        vec![piece(
            json!({ "content": "You are welcome." }),
            json!("stop"),
        )],
    ])
    .await;
    let shown = e
        .connect("other", &format!("{url}/v1"), json!({ "vision": true }))
        .await;
    assert_eq!(shown["settings"]["ready"], true);
    assert_eq!(
        shown["settings"]["accounts"]["other"]["model"],
        "gpt-9-test"
    );
    assert!(!shown.to_string().contains(KEY));
    let mode = std::fs::metadata(e.paths.chat_settings()).unwrap();
    assert_eq!(
        mode.permissions().mode() & 0o777,
        0o600,
        "only for its owner"
    );

    let id = e.say("Make a picture of a fox").await;
    let chat = e.finished(&id).await;
    let items = chat["items"].as_array().unwrap();
    let kinds: Vec<&str> = items.iter().map(|i| i["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "assistant", "tool", "assistant"], "{chat}");
    assert_eq!(items[2]["state"], "done", "{chat}");
    let asset = items[2]["assets"][0].as_str().unwrap();
    let found = e.client.get_value(&format!("/api/assets/{asset}")).await;
    assert_eq!(found.unwrap()["origin"], "generated");
    assert_eq!(items[3]["text"], "Here is your fox.");
    assert_eq!(chat["usage"]["input"], 100);
    assert!(!chat.to_string().contains(KEY));

    // The model was given the tools, and then the result with its picture.
    let first = service.request(0);
    let tools: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    for name in [
        "image_generate",
        "video_assemble",
        "read_guide",
        "write_scene",
    ] {
        assert!(tools.contains(&name), "{name}");
    }
    assert!(!first["tools"].to_string().contains("wait_s\":"));
    let messages = service.request(1)["messages"].clone();
    assert_eq!(messages[3]["role"], "tool");
    assert!(messages[3]["content"].as_str().unwrap().contains(asset));
    assert_eq!(messages[4]["content"][1]["type"], "image_url");

    // It goes on where it was, also after a restart.
    e.daemon.stop().await.unwrap();
    let cfg = Config {
        port: 0,
        ..Config::default()
    };
    let daemon = daemon::start_with(e.paths.clone(), cfg, Arc::new(sysmem::Os))
        .await
        .unwrap();
    let client = DaemonClient::connect(&e.paths, false).await.unwrap();
    let e = Env {
        daemon,
        client,
        ..e
    };
    let url = format!("/api/chats/{id}/messages");
    let body = json!({ "text": "Thanks", "assets": [asset] });
    e.client.post_value(&url, &body).await.unwrap();
    e.finished(&id).await;
    let messages = service.request(2)["messages"].clone();
    let last = messages.as_array().unwrap().last().unwrap().clone();
    assert!(last["content"].as_str().unwrap().contains(asset), "{last}");
    assert_eq!(messages.as_array().unwrap().len(), 7);
    e.daemon.stop().await.unwrap();
}

fn block(i: u32, start: Value, delta: Value) -> Vec<Value> {
    vec![
        json!({ "type": "content_block_start", "index": i, "content_block": start }),
        json!({ "type": "content_block_delta", "index": i, "delta": delta }),
        json!({ "type": "content_block_stop", "index": i }),
    ]
}

fn claude(blocks: Vec<Vec<Value>>, stop: &str) -> Vec<Value> {
    let usage = json!({ "input_tokens": 10, "output_tokens": 1, "cache_read_input_tokens": 90 });
    let mut out = vec![json!({ "type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-6",
        "content": [], "stop_reason": null, "stop_sequence": null, "usage": usage } })];
    out.extend(blocks.into_iter().flatten());
    out.push(
        json!({ "type": "message_delta", "usage": { "output_tokens": 20 },
        "delta": { "stop_reason": stop, "stop_sequence": null } }),
    );
    out.push(json!({ "type": "message_stop" }));
    out
}

fn thinking(i: u32) -> Vec<Value> {
    block(
        i,
        json!({ "type": "thinking", "thinking": "", "signature": "" }),
        json!({ "type": "signature_delta", "signature": "signed" }),
    )
}

fn says(i: u32, text: &str) -> Vec<Value> {
    block(
        i,
        json!({ "type": "text", "text": "" }),
        json!({ "type": "text_delta", "text": text }),
    )
}

fn uses(i: u32, name: &str, input: &str) -> Vec<Value> {
    block(
        i,
        json!({ "type": "tool_use", "id": format!("toolu_{i}"), "name": name, "input": {} }),
        json!({ "type": "input_json_delta", "partial_json": input }),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_runs_tools_and_is_sent_its_reasoning_back() {
    let e = env().await;
    let (service, url) = Service::start(vec![
        claude(
            vec![
                thinking(0),
                uses(1, "read_guide", r#"{"guide":"kinokiln-image"}"#),
                uses(2, "image_generate", r#"{"prompt": 5"#),
            ],
            "tool_use",
        ),
        claude(vec![says(0, "Ready.")], "end_turn"),
        // Cut off in the middle of a call: it must not run.
        claude(
            vec![says(0, "Now"), uses(1, "image_generate", "{}")],
            "max_tokens",
        ),
        claude(vec![says(0, "Better.")], "end_turn"),
    ])
    .await;
    e.connect("claude", &url, json!({})).await;
    let id = e.say("Hello").await;
    let chat = e.finished(&id).await;
    let items = &chat["items"];
    assert_eq!(items[1]["name"], "read_guide", "{chat}");
    assert_eq!(items[1]["state"], "done");
    assert_eq!(items[2]["state"], "failed", "its input was not JSON");
    assert_eq!(items[3]["text"], "Ready.");
    let usage = &chat["usage"];
    assert_eq!(
        (&usage["input"], &usage["cached"]),
        (&json!(200), &json!(180))
    );
    // Twice 10 new, 90 cached and 20 written tokens, at $4, $0.20 and $20 a million.
    let cost = usage["cost"].as_f64().unwrap();
    assert!((cost - 0.000_916).abs() < 1e-9, "{usage}");
    let spent = async || e.client.get_value("/api/chat/spending").await.unwrap();
    assert_eq!(spent().await["spent"], usage["cost"]);
    assert!(spent().await["credit"].is_null());
    let credit = json!({ "provider": "claude", "amount": 100 });
    let set = e.client.post_value("/api/chat/spending", &credit).await;
    assert_eq!(set.unwrap()["credit"]["left"], 100.0);

    let first = service.request(0);
    assert_eq!(first["model"], "claude-opus-5-6");
    assert_eq!(first["fallbacks"], "default");
    let betas = service.requests.lock().unwrap()[0].1["anthropic-beta"].clone();
    assert!(betas.to_str().unwrap().contains("server-side-fallback"));
    let messages = service.request(1)["messages"].clone();
    assert_eq!(messages[1]["content"][0]["signature"], "signed");
    let results = messages[2]["content"].as_array().unwrap();
    assert_eq!(results.len(), 2, "both results, in one message");
    assert_eq!(results[0]["is_error"], false);
    assert_eq!(results[1]["is_error"], true);

    let url = format!("/api/chats/{id}/messages");
    let more = json!({ "text": "Go on" });
    e.client.post_value(&url, &more).await.unwrap();
    let chat = e.finished(&id).await;
    let left = spent().await["credit"]["left"].as_f64().unwrap();
    assert!(
        left < 100.0 && left > 99.99,
        "a reply cut off is paid for: {left}"
    );
    let items = chat["items"].as_array().unwrap();
    assert_eq!(items.last().unwrap()["kind"], "notice", "{chat}");
    assert_eq!(
        items[items.len() - 2]["text"],
        "Now",
        "the call did not run"
    );
    e.client.post_value(&url, &more).await.unwrap();
    let chat = e.finished(&id).await;
    assert_eq!(
        chat["items"].as_array().unwrap().last().unwrap()["text"],
        "Better."
    );
    e.daemon.stop().await.unwrap();
}

/// Claude searches, pauses, writes a plan and may not approve it itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_is_researched_and_then_approved_by_the_person() {
    let e = env().await;
    let whole = |i: u32, b: Value| {
        vec![
            json!({ "type": "content_block_start", "index": i, "content_block": b }),
            json!({ "type": "content_block_stop", "index": i }),
        ]
    };
    let search = || {
        block(
            0,
            json!({ "type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {} }),
            json!({ "type": "input_json_delta", "partial_json": r#"{"query":"lamps"}"# }),
        )
    };
    let found = whole(
        1,
        json!({ "type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": [
            { "type": "web_search_result", "url": "https://example.com/a_(b)", "title": "Lamps",
              "encrypted_content": "sealed", "page_age": null }] }),
    );
    let mut cites = says(0, "Lamps are old.");
    let citation = json!({ "type": "web_search_result_location", "cited_text": "old",
        "url": "https://example.com/a_(b)", "title": "Lamps", "encrypted_index": "x" });
    cites.insert(
        2,
        json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "citations_delta", "citation": citation } }),
    );
    let mut paused = claude(vec![search(), found], "pause_turn");
    let at = paused.len() - 2;
    paused[at]["usage"]["server_tool_use"] =
        json!({ "web_search_requests": 2, "web_fetch_requests": 0 });
    let plan = json!({ "id": "Lamp", "plan": { "idea": "A lamp.",
        "shots": [{ "seconds": 2, "picture": "A lamp" }] } })
    .to_string();
    let approve = r#"{"id":"lamp","approve":true}"#;
    let (service, url) = Service::start(vec![
        paused,
        claude(vec![cites], "end_turn"),
        claude(vec![uses(0, "project_update", &plan)], "tool_use"),
        claude(vec![uses(0, "project_update", approve)], "tool_use"),
        claude(vec![says(0, "Read it.")], "end_turn"),
        claude(vec![uses(0, "project_update", approve)], "tool_use"),
        claude(vec![says(0, "Off we go.")], "end_turn"),
    ])
    .await;
    e.connect("claude", &url, json!({})).await;
    let id = e.say("Research lamps").await;
    let chat = e.finished(&id).await;
    let items = &chat["items"];
    assert_eq!(items[1]["name"], "web_search", "{chat}");
    let text = items[2]["text"].as_str().unwrap();
    assert!(
        text.contains("[Lamps](https://example.com/a_%28b%29)"),
        "{text}"
    );
    assert_eq!(chat["usage"]["searches"], 2);
    assert!(chat["usage"]["cost"].as_f64().unwrap() > 0.02);
    let first = service.request(0);
    assert!(first["tools"].to_string().contains("web_search_2025"));
    let after = service.request(1)["messages"].clone();
    assert_eq!(
        after.as_array().unwrap().len(),
        2,
        "nothing is added after a pause"
    );
    let sealed = &after[1]["content"][1]["content"][0]["encrypted_content"];
    assert_eq!(sealed, "sealed");

    let status = async || {
        let v = e.client.get_value("/api/projects/lamp").await.unwrap();
        v["project"]["plan"].clone()
    };
    let url = format!("/api/chats/{id}/messages");
    let say = async |t: &str| {
        e.client
            .post_value(&url, &json!({ "text": t }))
            .await
            .unwrap();
        e.finished(&id).await
    };
    let chat = say("Plan a film").await;
    let last = chat["items"].as_array().unwrap();
    assert_eq!(last[last.len() - 2]["state"], "failed", "{chat}");
    assert_eq!(status().await["status"], "waiting");
    assert_eq!(status().await["chat"], *id);
    say("Approve").await;
    assert_eq!(status().await["status"], "approved");

    let off = json!({ "provider": "claude", "web": false });
    let set = e.client.post_value("/api/chat/settings", &off).await;
    assert_eq!(set.unwrap()["settings"]["web"], false);
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_keeps_its_reasoning_between_calls() {
    let e = env().await;
    let done = |output: Value| {
        json!({ "type": "response.completed", "response": { "output": output,
            "usage": { "input_tokens": 50, "output_tokens": 5,
                "input_tokens_details": { "cached_tokens": 40 } } } })
    };
    let reasoning =
        json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "x", "summary": [] });
    let call = json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1",
        "name": "status", "arguments": "" });
    let message = json!({ "type": "message", "role": "assistant",
        "content": [{ "type": "output_text", "text": "All good." }] });
    let (service, url) = Service::start(vec![
        vec![done(json!([reasoning, call]))],
        vec![
            json!({ "type": "response.output_text.delta", "delta": "All good." }),
            done(json!([message])),
        ],
    ])
    .await;
    e.connect("openai", &url, json!({})).await;
    let id = e.say("Is it working?").await;
    let chat = e.finished(&id).await;
    assert_eq!(chat["items"][1]["state"], "done", "{chat}");
    assert_eq!(chat["items"][2]["text"], "All good.");
    let usage = &chat["usage"];
    assert_eq!(
        (&usage["input"], &usage["cached"]),
        (&json!(100), &json!(80))
    );
    assert_eq!(usage["unpriced"], true, "a model without a known price");
    assert_eq!(service.requests.lock().unwrap()[0].0, "/responses");
    let second = service.request(1);
    assert_eq!(second["store"], false);
    assert!(
        second["tools"]
            .to_string()
            .contains(r#"{"type":"web_search"}"#)
    );
    assert_eq!(second["input"][1]["encrypted_content"], "x");
    assert_eq!(second["input"][3]["type"], "function_call_output");
    assert_eq!(second["input"][3]["call_id"], "call_1");
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_cancels_what_the_chat_is_making() {
    let e = env().await;
    let (_, url) = Service::start(vec![calls_picture(picture(900, 0.05))]).await;
    e.connect("other", &url, json!({})).await;
    let id = e.say("A slow fox").await;
    let running = async || {
        let v = e.client.get_value("/api/jobs?limit=1").await.unwrap();
        v["jobs"][0]["status"].as_str().unwrap_or("").to_string()
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while running().await != "running" {
        assert!(Instant::now() < deadline, "{}", e.saved(&id));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let delete = e.client.post_value("/api/shutdown", &json!({})).await;
    assert!(delete.is_err(), "not in the middle of a chat");
    let stop = format!("/api/chats/{id}/stop");
    e.client.post_value(&stop, &json!({})).await.unwrap();
    let chat = e.finished(&id).await;
    assert_eq!(chat["items"][2]["state"], "stopped", "{chat}");
    while running().await != "cancelled" {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The call has its result, so the chat can go on.
    assert_eq!(
        chat["history"].as_array().unwrap().last().unwrap()["role"],
        "tool"
    );
    e.daemon.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_that_do_not_work_are_not_saved() {
    let e = env().await;
    let say = json!({ "text": "hi" });
    assert!(e.client.post_value("/api/chats", &say).await.is_err());
    let (_, url) = Service::start(vec![]).await;
    for provider in ["claude", "openai", "other"] {
        let body = json!({ "provider": provider, "key": "wrong", "base_url": url });
        let r = e.client.post_value("/api/chat/settings", &body).await;
        let said = format!("{:#}", r.unwrap_err());
        assert!(said.contains("did not accept this API key"), "{said}");
    }
    let body = json!({ "provider": "other", "base_url": "http://example.com/v1" });
    assert!(
        e.client
            .post_value("/api/chat/settings", &body)
            .await
            .is_err()
    );
    assert!(!e.paths.chat_settings().exists());
    e.daemon.stop().await.unwrap();
}

/// Two services stay connected: the page lists both, and moves between them without a key.
#[tokio::test(flavor = "multi_thread")]
async fn switching_between_connected_services() {
    let e = env().await;
    let (_, url) = Service::start(vec![]).await;
    let models = async |p: &str| {
        let path = format!("/api/chat/models?provider={p}");
        e.client.get_value(&path).await
    };
    e.connect("other", &url, json!({})).await;
    e.connect("openai", &url, json!({})).await;
    for p in ["other", "openai"] {
        assert_eq!(models(p).await.unwrap()["models"][0]["id"], "gpt-9-test");
    }
    assert!(models("claude").await.is_err(), "never connected");

    let to = json!({ "provider": "other", "model": "gpt-9-test" });
    let r = e
        .client
        .post_value("/api/chat/settings", &to)
        .await
        .unwrap();
    assert_eq!(r["settings"]["provider"], "other");
    for p in ["other", "openai"] {
        assert_eq!(r["settings"]["accounts"][p]["has_key"], true, "{p}");
    }
    assert!(!r.to_string().contains(KEY));
    e.daemon.stop().await.unwrap();
}
