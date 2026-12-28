//! One request to the model, whichever provider it is: the conversation goes out, text
//! streams back, and the reply says which tools to run. The history is kept in the
//! provider's own format, and is only ever added to.

use serde_json::{Value, json};

use super::settings::{Active, Provider};
use super::{claude, openai};

/// A tool as offered to the model.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// `Err`: what the model wrote is not a JSON object.
    pub input: Result<serde_json::Map<String, Value>, String>,
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub text: String,
    /// (media type, base64)
    pub images: Vec<(String, String)>,
    pub error: bool,
}

impl Output {
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Everything read: cached, written to the cache, or neither.
    pub input: u64,
    pub cached: u64,
    pub cache_write: u64,
    pub output: u64,
    /// Web searches, which are billed one by one.
    pub searches: u64,
    /// US$, as far as the prices are known.
    pub cost: f64,
    /// Some of it was with a model whose price is not known.
    pub unpriced: bool,
}

impl Usage {
    pub fn priced(mut self, cost: Option<f64>) -> Self {
        self.cost = cost.unwrap_or(0.0);
        self.unpriced = cost.is_none();
        self
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, o: Self) {
        self.input += o.input;
        self.cached += o.cached;
        self.cache_write += o.cache_write;
        self.cost += o.cost;
        self.unpriced |= o.unpriced;
        self.output += o.output;
        self.searches += o.searches;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Done,
    /// Run the calls and go on.
    Tools,
    /// It ended early: why, for the person. Its calls may be cut off and must not run.
    Early(String),
}

#[derive(Debug)]
pub struct Reply {
    /// What to add to the history.
    pub entries: Vec<Value>,
    pub calls: Vec<Call>,
    pub stop: Stop,
    pub usage: Usage,
}

/// What streams in while the model replies.
pub enum Piece<'a> {
    Text(&'a str),
    /// The provider is searching the web for it, or reading a page.
    Web,
}

/// The pages a reply is based on, as a line to show under it.
pub fn sources(mut pages: Vec<(String, String)>) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    pages.retain(|(url, _)| url.starts_with("http") && seen.insert(url.clone()));
    let links: Vec<String> = pages
        .iter()
        .map(|(url, title)| {
            let title: String = title
                .chars()
                .map(|c| if "[]\n".contains(c) { ' ' } else { c })
                .take(80)
                .collect();
            let title = if title.trim().is_empty() {
                url
            } else {
                title.trim()
            };
            // A bracket in an address would end the link early.
            format!("[{title}]({})", url.replace('(', "%28").replace(')', "%29"))
        })
        .collect();
    (!links.is_empty()).then(|| format!("\n\nSources: {}", links.join(", ")))
}

pub struct Request<'a> {
    pub to: &'a Active,
    pub system: &'a str,
    pub tools: &'a [ToolSpec],
    pub history: &'a [Value],
}

pub async fn send(req: Request<'_>, on: &mut (dyn FnMut(Piece) + Send)) -> Result<Reply, String> {
    match req.to.provider {
        Provider::Claude => claude::send(req, on).await,
        Provider::Openai => openai::responses(req, on).await,
        Provider::Other => openai::completions(req, on).await,
    }
}

/// The models the account can use, best first. Also the check that the key works.
pub async fn models(to: &Active) -> Result<Vec<Value>, String> {
    match to.provider {
        Provider::Claude => claude::models(to).await,
        Provider::Openai | Provider::Other => openai::models(to).await,
    }
}

pub fn user_entry(text: &str) -> Value {
    json!({ "role": "user", "content": text })
}

pub fn assistant_entry(text: &str) -> Value {
    json!({ "role": "assistant", "content": text })
}

/// The results of a reply's calls, all of them, in the provider's format.
pub fn result_entries(to: &Active, results: &[(Call, Output)]) -> Vec<Value> {
    match to.provider {
        Provider::Claude => claude::results(results),
        Provider::Openai => openai::response_results(results),
        Provider::Other => openai::completion_results(results, to.vision),
    }
}

/// Parse a call's arguments; models write nothing at all for a tool without any.
pub fn parse_input(text: &str) -> Result<serde_json::Map<String, Value>, String> {
    if text.trim().is_empty() {
        return Ok(Default::default());
    }
    serde_json::from_str(text).map_err(|_| text.to_string())
}
