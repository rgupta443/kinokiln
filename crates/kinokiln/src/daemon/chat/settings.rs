//! Which model the chat talks to, and the person's keys. Kept in `~/Kinokiln/chat.json`,
//! readable only by them; a key goes to its own provider and never back to the page.

use std::collections::BTreeMap;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::paths::Paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Anthropic's Messages API.
    Claude,
    /// OpenAI's Responses API.
    Openai,
    /// Any server with OpenAI's chat completions format: LM Studio, Ollama, OpenRouter.
    Other,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Claude, Provider::Openai, Provider::Other];

    fn base_url(self) -> &'static str {
        match self {
            Provider::Claude => "https://api.anthropic.com",
            Provider::Openai => "https://api.openai.com/v1",
            Provider::Other => "http://127.0.0.1:1234/v1",
        }
    }
}

/// One provider as the person set it up.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub key: String,
    pub model: String,
    /// Empty: the provider's own address.
    pub base_url: String,
    /// `other` only: the model can look at pictures.
    pub vision: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub provider: Option<Provider>,
    pub accounts: BTreeMap<Provider, Account>,
    /// The person does not want the chat to search the web.
    pub no_web: bool,
}

/// The provider and account in use, resolved.
#[derive(Debug, Clone)]
pub struct Active {
    pub provider: Provider,
    pub key: String,
    pub model: String,
    pub base_url: String,
    pub vision: bool,
    /// The provider searches the web for the model. Local and other services have no such
    /// tool that works everywhere.
    pub web: bool,
}

/// A change from the page. Fields left out stay as they are.
#[derive(Debug, Deserialize)]
pub struct Change {
    pub provider: Provider,
    pub key: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub vision: Option<bool>,
    pub web: Option<bool>,
}

impl Settings {
    pub fn load(paths: &Paths) -> anyhow::Result<Self> {
        match std::fs::read(paths.chat_settings()) {
            Ok(b) => serde_json::from_slice(&b)
                .with_context(|| format!("reading {}", paths.chat_settings().display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        crate::daemon::write_private(&paths.chat_settings(), &serde_json::to_vec_pretty(self)?)
    }

    pub fn active(&self) -> Option<Active> {
        self.resolve(self.provider?)
    }

    pub fn resolve(&self, provider: Provider) -> Option<Active> {
        let a = self.accounts.get(&provider)?;
        Some(Active {
            provider,
            key: a.key.clone(),
            model: a.model.clone(),
            base_url: match a.base_url.as_str() {
                "" => provider.base_url().into(),
                url => url.into(),
            },
            vision: a.vision || provider != Provider::Other,
            web: !self.no_web && provider != Provider::Other,
        })
    }

    /// The settings with `change` made, and the account it is about.
    pub fn with(&self, change: Change) -> Result<(Self, Active), String> {
        let mut next = self.clone();
        let provider = change.provider;
        let a = next.accounts.entry(provider).or_default();
        if let Some(url) = change.base_url {
            let url = url.trim().trim_end_matches('/').to_string();
            if !url.is_empty() {
                check_url(&url)?;
            }
            if url != a.base_url {
                // A key belongs to the address it was given for.
                a.key.clear();
                a.base_url = url;
            }
        }
        if let Some(key) = change.key {
            let key = key.trim();
            if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err("that key has a space or line break in it; copy it again".into());
            }
            a.key = key.into();
        }
        if let Some(model) = change.model {
            a.model = model.trim().into();
        }
        if let Some(v) = change.vision {
            a.vision = v;
        }
        if provider != Provider::Other && a.key.is_empty() {
            return Err("an API key is needed".into());
        }
        if let Some(web) = change.web {
            next.no_web = !web;
        }
        next.provider = Some(provider);
        let active = next.resolve(provider).expect("just added");
        Ok((next, active))
    }

    /// What the page may see: everything but the keys.
    pub fn public(&self) -> Value {
        let accounts: BTreeMap<_, _> = Provider::ALL
            .iter()
            .map(|p| {
                let a = self.accounts.get(p).cloned().unwrap_or_default();
                let view = json!({
                    "has_key": !a.key.is_empty(),
                    "model": a.model,
                    "base_url": if a.base_url.is_empty() { p.base_url() } else { &a.base_url },
                    "vision": a.vision,
                });
                (*p, view)
            })
            .collect();
        json!({
            "provider": self.provider,
            "ready": self.active().is_some_and(|a| !a.model.is_empty()),
            "accounts": accounts,
            "web": !self.no_web,
        })
    }
}

/// Keys and conversations only travel encrypted, or stay on this Mac.
fn check_url(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|_| "that address is not a URL".to_string())?;
    let local = matches!(
        parsed.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    );
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if local => Ok(()),
        "http" => Err("use an https address, or one on this Mac".into()),
        _ => Err("the address must start with https:// (or http:// on this Mac)".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(provider: Provider) -> Change {
        Change {
            provider,
            key: None,
            model: None,
            base_url: None,
            vision: None,
            web: None,
        }
    }

    #[test]
    fn keys_are_kept_but_never_shown() {
        let set = Change {
            key: Some(" sk-secret \n".into()),
            model: Some("m".into()),
            ..change(Provider::Claude)
        };
        let (s, active) = Settings::default().with(set).unwrap();
        assert_eq!(active.key, "sk-secret");
        assert_eq!(active.base_url, "https://api.anthropic.com");
        assert!(!s.public().to_string().contains("secret"));
        assert_eq!(s.public()["accounts"]["claude"]["has_key"], true);
        assert_eq!(s.public()["ready"], true);
        // A later change of model keeps the key.
        let set = Change {
            model: Some("n".into()),
            ..change(Provider::Claude)
        };
        assert_eq!(s.with(set).unwrap().1.key, "sk-secret");
    }

    #[test]
    fn a_key_does_not_follow_to_another_address() {
        let at = |url: &str, key: Option<&str>| Change {
            key: key.map(Into::into),
            base_url: Some(url.into()),
            ..change(Provider::Other)
        };
        let (s, _) = Settings::default()
            .with(at("https://a.example/v1", Some("k")))
            .unwrap();
        assert_eq!(
            s.with(at("https://a.example/v1/", None)).unwrap().1.key,
            "k"
        );
        assert_eq!(s.with(at("https://b.example/v1", None)).unwrap().1.key, "");
    }

    #[test]
    fn addresses_are_encrypted_or_local() {
        for ok in [
            "https://x.example/v1",
            "http://localhost:1234",
            "http://127.0.0.1:1/v1",
        ] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://x.example",
            "http://localhost.evil.example",
            "file:///etc",
            "x",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hosted_providers_need_a_key() {
        assert!(Settings::default().with(change(Provider::Openai)).is_err());
        assert!(Settings::default().with(change(Provider::Other)).is_ok());
    }
}
