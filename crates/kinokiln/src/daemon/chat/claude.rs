//! Claude, through Anthropic's SDK.

use anthropic::types::beta::messages::{
    BetaContentBlock, BetaMessageParam, BetaMessageStreamEvent, BetaStopReason, MessageCreateParams,
};
use anthropic::{ApiErrorKind, CallError, Client, ClientBuilder, StreamError};
use serde_json::{Value, json};

use super::llm::{Call, Output, Piece, Reply, Request, Stop, Usage, sources};
use super::settings::Active;
use super::spending;

const MODELS: [(&str, &str); 3] = [
    ("claude-opus-5-6", "Claude Opus 5.6 (recommended)"),
    ("claude-sonnet-5-6", "Claude Sonnet 5.6 (costs less)"),
    ("claude-haiku-5-5", "Claude Haiku 5.5 (costs least)"),
];

fn client(to: &Active) -> Result<Client, String> {
    ClientBuilder::new()
        .api_key(&to.key)
        .base_url(&to.base_url)
        .build()
        .map_err(|e| e.to_string())
}

fn body(req: &Request) -> Value {
    let mut tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name, "description": t.description, "input_schema": t.schema,
                "eager_input_streaming": true,
            })
        })
        .collect();
    if req.to.web {
        // The plain versions: they work with every model and keep no code container.
        tools.push(json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 8 }));
        tools.push(
            json!({ "type": "web_fetch_20250910", "name": "web_fetch", "max_uses": 8,
            "max_content_tokens": 12000 }),
        );
    }
    let mut body = json!({
        "model": req.to.model,
        "max_tokens": 64000,
        "thinking": { "type": "adaptive" },
        "output_config": { "effort": "medium" },
        // Tools and instructions are the same for every chat; the top-level one follows the
        // conversation as it grows.
        "system": [{ "type": "text", "text": req.system, "cache_control": { "type": "ephemeral" } }],
        "cache_control": { "type": "ephemeral" },
        "tools": tools,
        "messages": req.history,
    });
    if has_fallback(&req.to.model) {
        body["fallbacks"] = json!("default");
    }
    body
}

/// If the model declines a request, another one answers it. Haiku has no such stand-in.
fn has_fallback(model: &str) -> bool {
    !model.contains("haiku")
}

pub async fn send(req: Request<'_>, on: &mut (dyn FnMut(Piece) + Send)) -> Result<Reply, String> {
    let mut params: MessageCreateParams =
        serde_json::from_value(body(&req)).map_err(|e| format!("building the request: {e}"))?;
    if has_fallback(&req.to.model) {
        params = params.add_beta("server-side-fallback-2026-07-01");
    }
    let client = client(req.to)?;
    let mut stream = client
        .beta()
        .messages()
        .create_stream(params)
        .accumulate()
        .await
        .map_err(call_error)?;
    while let Some(event) = stream.try_next().await.map_err(stream_error)? {
        if let Some(text) = event.text_delta() {
            on(Piece::Text(text));
        }
        if let BetaMessageStreamEvent::ContentBlockStart(b) = event
            && b.content_block.kind() == "server_tool_use"
        {
            on(Piece::Web);
        }
    }
    let mut message = stream.final_message().await.map_err(stream_error)?;
    if let Some(line) = sources(cited(
        &serde_json::to_value(&message.content).unwrap_or_default(),
    )) {
        on(Piece::Text(&line));
    }

    let stop = match &message.stop_reason {
        // A pause in a long search: it goes on when the reply so far is sent back.
        Some(BetaStopReason::ToolUse | BetaStopReason::PauseTurn) => Stop::Tools,
        Some(BetaStopReason::EndTurn | BetaStopReason::StopSequence) => Stop::Done,
        Some(BetaStopReason::MaxTokens) => {
            Stop::Early("The reply was too long and was cut off. Ask it to go on.".into())
        }
        Some(BetaStopReason::Refusal) => Stop::Early("Claude declined this request.".into()),
        Some(BetaStopReason::ModelContextWindowExceeded) => {
            Stop::Early("This chat is too long for the model. Start a new one.".into())
        }
        other => Stop::Early(format!("The reply ended early ({other:?}).")),
    };
    // Thinking and calls from a model that then declined are not sent back.
    if let Some(at) = message.content.iter().rposition(|b| b.kind() == "fallback") {
        let mut i = 0;
        message.content.retain(|b| {
            i += 1;
            i > at || matches!(b.kind(), "text" | "fallback")
        });
    }
    message
        .content
        .retain(|b| !matches!(b, BetaContentBlock::Text(t) if t.text.is_empty()));
    let calls = message
        .tool_uses()
        .map(|c| Call {
            id: c.id.clone(),
            name: c.name.clone(),
            input: c
                .parse_input::<serde_json::Map<String, Value>>()
                .map_err(|e| e.to_string()),
        })
        .collect();
    let u = &message.usage;
    let cached = count(u.cache_read_input_tokens);
    let cache_write = count(u.cache_creation_input_tokens);
    let usage = Usage {
        input: count(u.input_tokens) + cache_write + cached,
        cached,
        cache_write,
        output: count(u.output_tokens),
        searches: u
            .server_tool_use
            .as_ref()
            .map_or(0, |s| count(s.web_search_requests)),
        ..Default::default()
    };
    // The model that answered, which is another one after a fallback.
    let usage = usage.priced(spending::cost(message.model.as_str(), &usage));
    // A reply that ended early can hold half a call, which cannot be sent back.
    let entries = match stop {
        Stop::Early(_) => vec![],
        _ if message.content.is_empty() => vec![],
        _ => {
            vec![serde_json::to_value(BetaMessageParam::from(message)).map_err(|e| e.to_string())?]
        }
    };
    Ok(Reply {
        entries,
        calls,
        stop,
        usage,
    })
}

/// (address, title) of what the text blocks cite.
fn cited(content: &Value) -> Vec<(String, String)> {
    let blocks = content.as_array().into_iter().flatten();
    blocks
        .flat_map(|b| b["citations"].as_array().into_iter().flatten())
        .filter_map(|c| {
            Some((
                c["url"].as_str()?.into(),
                c["title"].as_str().unwrap_or("").into(),
            ))
        })
        .collect()
}

fn count(n: impl Into<Option<i64>>) -> u64 {
    n.into().unwrap_or(0).max(0) as u64
}

/// Every result of a reply goes back in one message.
pub fn results(results: &[(Call, Output)]) -> Vec<Value> {
    if results.is_empty() {
        return vec![];
    }
    let blocks: Vec<Value> = results
        .iter()
        .map(|(call, out)| {
            let mut content = vec![json!({ "type": "text", "text": out.text })];
            content.extend(out.images.iter().map(|(mime, data)| {
                json!({ "type": "image",
                    "source": { "type": "base64", "media_type": mime, "data": data } })
            }));
            json!({ "type": "tool_result", "tool_use_id": call.id, "is_error": out.error,
                "content": content })
        })
        .collect();
    vec![json!({ "role": "user", "content": blocks })]
}

pub async fn models(to: &Active) -> Result<Vec<Value>, String> {
    // Listing is free, and fails if the key does not work.
    client(to)?
        .models()
        .list(anthropic::types::models::ModelListParams::new())
        .await
        .map_err(call_error)?;
    Ok(MODELS
        .iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect())
}

fn call_error(e: CallError) -> String {
    match &e {
        CallError::Api(a) => match a.kind() {
            ApiErrorKind::Authentication => "Anthropic did not accept this API key.".into(),
            ApiErrorKind::RateLimit => {
                "Anthropic's rate limit for this key was reached. Wait a little and try again."
                    .into()
            }
            ApiErrorKind::Overloaded => "Claude is overloaded right now. Try again shortly.".into(),
            _ => format!("Anthropic: {a}"),
        },
        CallError::Connection(_) | CallError::Timeout(_) => {
            "Could not reach Anthropic. Check the internet connection.".into()
        }
        _ => format!("Anthropic: {e}"),
    }
}

fn stream_error(e: StreamError) -> String {
    match &e {
        StreamError::Connection(_) | StreamError::Timeout(_) => {
            "The connection to Anthropic was lost in the middle of the reply. Try again.".into()
        }
        _ => format!("Anthropic: {e}"),
    }
}
