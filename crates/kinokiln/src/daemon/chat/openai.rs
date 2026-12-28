//! OpenAI's Responses API, and the chat completions format that local models and most other
//! services speak. OpenAI's own models only reason and use tools together in the former.

use std::time::Duration;

use serde_json::{Value, json};

use super::llm::{Call, Output, Piece, Reply, Request, Stop, Usage, parse_input, sources};
use super::settings::{Active, Provider};
use super::spending;

const TOO_LONG: &str = "The reply was too long and was cut off. Ask it to go on.";

// ---- Responses ----------------------------------------------------------------------

pub async fn responses(
    req: Request<'_>,
    on: &mut (dyn FnMut(Piece) + Send),
) -> Result<Reply, String> {
    let mut tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({ "type": "function", "name": t.name, "description": t.description,
                "parameters": t.schema, "strict": false })
        })
        .collect();
    if req.to.web {
        tools.push(json!({ "type": "web_search" }));
    }
    let body = json!({
        "model": req.to.model,
        "instructions": req.system,
        "input": req.history,
        "tools": tools,
        "stream": true,
        // Nothing is kept at OpenAI: its reasoning comes back encrypted and is sent along.
        "store": false,
        "include": ["reasoning.encrypted_content"],
    });
    let mut events = post(req.to, "responses", &body).await?;
    while let Some(ev) = events.next().await? {
        match ev["type"].as_str().unwrap_or("") {
            "response.output_text.delta" => on(Piece::Text(ev["delta"].as_str().unwrap_or(""))),
            "response.output_item.added" if ev["item"]["type"] == "web_search_call" => {
                on(Piece::Web)
            }
            "response.completed" => {
                if let Some(line) = sources(cited(&ev["response"])) {
                    on(Piece::Text(&line));
                }
                return Ok(read_response(&req.to.model, &ev["response"], None));
            }
            "response.incomplete" => {
                let r = &ev["response"];
                let why = match r["incomplete_details"]["reason"].as_str() {
                    Some("max_output_tokens") => TOO_LONG.into(),
                    Some(other) => format!("The reply was cut off ({other})."),
                    None => "The reply was cut off.".into(),
                };
                return Ok(read_response(&req.to.model, r, Some(why)));
            }
            "response.failed" => return Err(message(&ev["response"], "the request failed")),
            "error" => return Err(message(&ev, "the request failed")),
            _ => {}
        }
    }
    Err("The connection was lost in the middle of the reply. Try again.".into())
}

/// (address, title) of what the reply cites.
fn cited(r: &Value) -> Vec<(String, String)> {
    let each = |v: &Value| v.as_array().cloned().unwrap_or_default();
    each(&r["output"])
        .iter()
        .flat_map(|i| each(&i["content"]))
        .flat_map(|c| each(&c["annotations"]))
        .filter(|a| a["type"] == "url_citation")
        .map(|a| (text(&a["url"]), text(&a["title"])))
        .collect()
}

fn read_response(model: &str, r: &Value, early: Option<String>) -> Reply {
    let items = r["output"].as_array().cloned().unwrap_or_default();
    let calls: Vec<Call> = items
        .iter()
        .filter(|i| i["type"] == "function_call")
        .map(|i| Call {
            id: text(&i["call_id"]),
            name: text(&i["name"]),
            input: parse_input(i["arguments"].as_str().unwrap_or("")),
        })
        .collect();
    let stop = match early {
        Some(why) => Stop::Early(why),
        None if calls.is_empty() => Stop::Done,
        None => Stop::Tools,
    };
    let u = &r["usage"];
    let details = &u["input_tokens_details"];
    let usage = Usage {
        input: u["input_tokens"].as_u64().unwrap_or(0),
        cached: details["cached_tokens"].as_u64().unwrap_or(0),
        cache_write: details["cache_write_tokens"].as_u64().unwrap_or(0),
        output: u["output_tokens"].as_u64().unwrap_or(0),
        searches: items
            .iter()
            .filter(|i| i["type"] == "web_search_call" && i["action"]["type"] == "search")
            .count() as u64,
        ..Default::default()
    };
    Reply {
        entries: if matches!(stop, Stop::Early(_)) {
            vec![]
        } else {
            items
        },
        calls,
        stop,
        usage: usage.priced(spending::cost(model, &usage)),
    }
}

pub fn response_results(results: &[(Call, Output)]) -> Vec<Value> {
    results
        .iter()
        .map(|(call, out)| {
            let mut content = vec![json!({ "type": "input_text", "text": labelled(out) })];
            content.extend(out.images.iter().map(|(mime, data)| {
                json!({ "type": "input_image", "image_url": format!("data:{mime};base64,{data}") })
            }));
            json!({ "type": "function_call_output", "call_id": call.id, "output": content })
        })
        .collect()
}

/// These formats have no flag for a failed call.
fn labelled(out: &Output) -> String {
    match out.error {
        true => format!("Error: {}", out.text),
        false => out.text.clone(),
    }
}

// ---- chat completions ---------------------------------------------------------------

pub async fn completions(
    req: Request<'_>,
    on: &mut (dyn FnMut(Piece) + Send),
) -> Result<Reply, String> {
    let mut messages = vec![json!({ "role": "system", "content": req.system })];
    messages.extend_from_slice(req.history);
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({ "type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.schema } })
        })
        .collect();
    let body = json!({
        "model": req.to.model,
        "messages": messages,
        "tools": tools,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    let mut events = post(req.to, "chat/completions", &body).await?;
    let mut so_far = Completion::default();
    while let Some(ev) = events.next().await? {
        if !ev["error"].is_null() {
            return Err(message(&ev, "the request failed"));
        }
        if let Some(delta) = so_far.add(&ev) {
            on(Piece::Text(&delta));
        }
    }
    so_far.finish()
}

/// A streamed completion, put together from its pieces.
#[derive(Default)]
struct Completion {
    text: String,
    /// (id, name, arguments), by the index the server gives them.
    calls: std::collections::BTreeMap<u64, (String, String, String)>,
    finish: Option<String>,
    usage: Usage,
}

impl Completion {
    fn add(&mut self, ev: &Value) -> Option<String> {
        if let Some(input) = ev["usage"]["prompt_tokens"].as_u64() {
            self.usage = Usage {
                input,
                cached: ev["usage"]["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                output: ev["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                ..Default::default()
            }
            // OpenRouter says what it charged; most others do not.
            .priced(ev["usage"]["cost"].as_f64());
        }
        let choice = &ev["choices"][0];
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(f.into());
        }
        for c in choice["delta"]["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let id = c["id"].as_str().unwrap_or("");
            // Some servers send each call whole and leave the index out.
            let index = c["index"].as_u64().unwrap_or_else(|| {
                let last = self.calls.last_key_value().map(|(k, v)| (*k, v.0.clone()));
                match last {
                    None => 0,
                    Some((k, last_id)) if id.is_empty() || id == last_id => k,
                    Some((k, _)) => k + 1,
                }
            });
            let call = self.calls.entry(index).or_default();
            if !id.is_empty() {
                call.0 = id.into();
            }
            if call.1.is_empty() {
                call.1 = text(&c["function"]["name"]);
            }
            match &c["function"]["arguments"] {
                Value::String(s) => call.2.push_str(s),
                Value::Null => {}
                whole => call.2 = whole.to_string(),
            }
        }
        let delta = choice["delta"]["content"].as_str().unwrap_or("");
        self.text.push_str(delta);
        (!delta.is_empty()).then(|| delta.to_string())
    }

    fn finish(self) -> Result<Reply, String> {
        let Some(finish) = self.finish else {
            return Err("The connection was lost in the middle of the reply. Try again.".into());
        };
        let calls: Vec<Call> = self
            .calls
            .into_values()
            .enumerate()
            .map(|(i, (id, name, args))| Call {
                id: if id.is_empty() {
                    format!("call_{i}")
                } else {
                    id
                },
                name,
                input: parse_input(&args),
            })
            .collect();
        let stop = match finish.as_str() {
            "length" => Stop::Early(TOO_LONG.into()),
            "content_filter" => Stop::Early("The service declined this request.".into()),
            // Some servers say "stop" even when there are calls.
            _ if !calls.is_empty() => Stop::Tools,
            _ => Stop::Done,
        };
        let mut entry = json!({ "role": "assistant", "content": self.text });
        if !calls.is_empty() {
            entry["tool_calls"] = calls
                .iter()
                .map(|c| {
                    // The history must hold valid JSON even if the model's was not.
                    let args = Value::Object(c.input.clone().unwrap_or_default()).to_string();
                    json!({ "id": c.id, "type": "function",
                        "function": { "name": c.name, "arguments": args } })
                })
                .collect();
        }
        let empty = matches!(stop, Stop::Early(_)) || (self.text.is_empty() && calls.is_empty());
        Ok(Reply {
            entries: if empty { vec![] } else { vec![entry] },
            calls,
            stop,
            usage: self.usage,
        })
    }
}

/// Tool messages hold only text here, so pictures follow in a message of their own.
pub fn completion_results(results: &[(Call, Output)], vision: bool) -> Vec<Value> {
    let mut out: Vec<Value> = results
        .iter()
        .map(|(call, o)| json!({ "role": "tool", "tool_call_id": call.id, "content": labelled(o) }))
        .collect();
    let images: Vec<Value> = results
        .iter()
        .flat_map(|(_, o)| &o.images)
        .map(|(mime, data)| {
            json!({ "type": "image_url",
                "image_url": { "url": format!("data:{mime};base64,{data}") } })
        })
        .collect();
    if vision && !images.is_empty() {
        let mut content =
            vec![json!({ "type": "text", "text": "(The pictures from the tool results above.)" })];
        content.extend(images);
        out.push(json!({ "role": "user", "content": content }));
    }
    out
}

// ---- both ---------------------------------------------------------------------------

pub async fn get(to: &Active, path: &str) -> Result<Value, String> {
    let res = http()
        .get(format!("{}/{path}", to.base_url))
        .headers(auth(to)?)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| unreachable(to, &e))?;
    if !res.status().is_success() {
        return Err(refused(to, res).await);
    }
    res.json()
        .await
        .map_err(|_| format!("{} did not answer as expected.", to.base_url))
}

pub async fn models(to: &Active) -> Result<Vec<Value>, String> {
    let v = get(to, "models").await?;
    let mut list = v["data"].as_array().cloned().unwrap_or_default();
    if to.provider == Provider::Openai {
        list.retain(|m| m["id"].as_str().is_some_and(is_chat_model));
        list.sort_by_key(|m| std::cmp::Reverse(m["created"].as_i64().unwrap_or(0)));
    }
    Ok(list
        .iter()
        .filter_map(|m| m["id"].as_str())
        .map(|id| json!({ "id": id, "name": id }))
        .collect())
}

/// OpenAI lists everything it serves, also for pictures, sound and search.
fn is_chat_model(id: &str) -> bool {
    const OTHER: [&str; 11] = [
        "image",
        "audio",
        "realtime",
        "tts",
        "transcribe",
        "search",
        "instruct",
        "embedding",
        "codex",
        "gpt-3",
        "live",
    ];
    id.starts_with("gpt-") && !OTHER.iter().any(|o| id.contains(o))
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // Between two pieces of a reply; a local model can think for long before the first.
        .read_timeout(Duration::from_secs(600))
        // A key must not follow a redirect somewhere else.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

fn auth(to: &Active) -> Result<reqwest::header::HeaderMap, String> {
    let mut h = reqwest::header::HeaderMap::new();
    if !to.key.is_empty() {
        let mut v = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", to.key))
            .map_err(|_| "that key has characters a key cannot have".to_string())?;
        v.set_sensitive(true);
        h.insert(reqwest::header::AUTHORIZATION, v);
    }
    Ok(h)
}

/// Send a request, trying again if the service is busy.
async fn post(to: &Active, path: &str, body: &Value) -> Result<Events, String> {
    let client = http();
    let mut wait = Duration::from_secs(2);
    for attempt in 0.. {
        let res = client
            .post(format!("{}/{path}", to.base_url))
            .headers(auth(to)?)
            .json(body)
            .send()
            .await
            .map_err(|e| unreachable(to, &e))?;
        let status = res.status();
        if status.is_success() {
            return Ok(Events {
                res,
                buf: vec![],
                done: false,
            });
        }
        if attempt == 2 || !(status.as_u16() == 429 || status.is_server_error()) {
            return Err(refused(to, res).await);
        }
        tokio::time::sleep(wait).await;
        wait *= 3;
    }
    unreachable!()
}

fn who(to: &Active) -> &str {
    match to.provider {
        Provider::Openai => "OpenAI",
        _ => &to.base_url,
    }
}

fn unreachable(to: &Active, e: &reqwest::Error) -> String {
    tracing::debug!("chat: {e:?}");
    match to.provider {
        Provider::Other => format!(
            "Nothing answers at {}. Is the model server running?",
            to.base_url
        ),
        _ => format!(
            "Could not reach {}. Check the internet connection.",
            who(to)
        ),
    }
}

async fn refused(to: &Active, res: reqwest::Response) -> String {
    let status = res.status();
    let body: Value = res.json().await.unwrap_or_default();
    match status.as_u16() {
        401 | 403 => format!("{} did not accept this API key.", who(to)),
        _ => format!("{}: {}", who(to), message(&body, &status.to_string())),
    }
}

fn message(v: &Value, or: &str) -> String {
    [&v["error"]["message"], &v["error"], &v["message"]]
        .iter()
        .find_map(|m| m.as_str())
        .unwrap_or(or)
        .chars()
        .take(500)
        .collect()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}

/// The JSON events of a server-sent event stream.
struct Events {
    res: reqwest::Response,
    buf: Vec<u8>,
    done: bool,
}

impl Events {
    async fn next(&mut self) -> Result<Option<Value>, String> {
        loop {
            while let Some(end) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=end).collect();
                if let Some(v) = data_line(&line) {
                    return Ok(Some(v));
                }
            }
            if self.done {
                return Ok(None);
            }
            match self.res.chunk().await {
                Ok(Some(bytes)) => self.buf.extend_from_slice(&bytes),
                Ok(None) => {
                    self.done = true;
                    self.buf.push(b'\n');
                }
                Err(_) => {
                    return Err(
                        "The connection was lost in the middle of the reply. Try again.".into(),
                    );
                }
            }
        }
    }
}

/// Every event here is one `data:` line of JSON; `[DONE]` is not.
fn data_line(line: &[u8]) -> Option<Value> {
    let line = std::str::from_utf8(line).ok()?.trim();
    serde_json::from_str(line.strip_prefix("data:")?.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(delta: Value) -> Value {
        json!({ "choices": [{ "delta": delta }] })
    }

    #[test]
    fn calls_are_put_together_from_pieces() {
        let mut c = Completion::default();
        assert_eq!(
            c.add(&chunk(json!({ "content": "On it." }))).unwrap(),
            "On it."
        );
        for d in [
            json!({ "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "x", "arguments": "{\"n\"" } }] }),
            json!({ "tool_calls": [{ "index": 1, "id": "b", "function": { "name": "y", "arguments": "" } }] }),
            json!({ "tool_calls": [{ "index": 0, "function": { "arguments": ":1}" } }] }),
        ] {
            assert!(c.add(&chunk(d)).is_none());
        }
        c.add(&json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }));
        let r = c.finish().unwrap();
        assert_eq!(r.stop, Stop::Tools);
        assert_eq!(r.calls[0].input.as_ref().unwrap()["n"], 1);
        assert!(r.calls[1].input.as_ref().unwrap().is_empty());
        assert_eq!(r.entries[0]["tool_calls"][1]["function"]["arguments"], "{}");
    }

    #[test]
    fn calls_without_an_index_stay_apart() {
        let mut c = Completion::default();
        for id in ["a", "b"] {
            c.add(&chunk(json!({ "tool_calls": [{ "id": id, "function": { "name": id, "arguments": { "k": id } } }] })));
        }
        c.finish = Some("stop".into());
        let r = c.finish().unwrap();
        assert_eq!(
            r.stop,
            Stop::Tools,
            "there are calls, whatever the server says"
        );
        assert_eq!(r.calls.len(), 2);
        assert_eq!(r.calls[1].input.as_ref().unwrap()["k"], "b");
    }

    #[test]
    fn a_cut_off_reply_leaves_nothing_to_run_or_send_back() {
        let mut c = Completion::default();
        c.add(&chunk(json!({ "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "x", "arguments": "{\"n" } }] })));
        c.finish = Some("length".into());
        let r = c.finish().unwrap();
        assert!(matches!(r.stop, Stop::Early(_)) && r.entries.is_empty());
        assert!(Completion::default().finish().is_err(), "no end was sent");
    }

    #[test]
    fn pictures_only_go_to_models_that_see() {
        let call = Call {
            id: "a".into(),
            name: "x".into(),
            input: Ok(Default::default()),
        };
        let out = Output {
            text: "ok".into(),
            images: vec![("image/jpeg".into(), "AA".into())],
            error: false,
        };
        let r = [(call, out)];
        assert_eq!(completion_results(&r, false).len(), 1);
        assert_eq!(
            completion_results(&r, true)[1]["content"][1]["type"],
            "image_url"
        );
        assert_eq!(response_results(&r)[0]["output"][1]["type"], "input_image");
    }

    #[test]
    fn only_chat_models_are_offered() {
        assert!(is_chat_model("gpt-6.2-sol"));
        for id in [
            "gpt-image-2",
            "gpt-4o-audio",
            "text-embedding-3",
            "whisper-1",
        ] {
            assert!(!is_chat_model(id), "{id}");
        }
    }
}
