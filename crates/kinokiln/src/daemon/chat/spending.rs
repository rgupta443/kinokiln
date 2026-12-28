//! What the chat costs. Neither Anthropic nor OpenAI lets an app read the credit left on an
//! account, so it is counted here: each reply at the published prices, taken off the credit
//! the person says they have. OpenRouter does tell, and is asked.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::llm::Usage;
use super::settings::{Active, Provider};
use crate::paths::Paths;
use crate::util::{now, year_month};

/// US$ per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Price {
    input: f64,
    cached: f64,
    cache_write: f64,
    output: f64,
}

/// (model, input, cached, cache write, output), from the providers' price pages on
/// 28 December 2026. Cache writes are the short ones the chat uses.
const PRICES: [(&str, f64, f64, f64, f64); 26] = [
    // platform.claude.com/docs/en/about-claude/pricing
    ("claude-opus-5-6", 4.0, 0.2, 5.0, 20.0),
    ("claude-opus-5-5", 4.0, 0.2, 5.0, 20.0),
    ("claude-opus-5", 5.0, 0.5, 6.25, 25.0),
    ("claude-opus-4-8", 5.0, 0.5, 6.25, 25.0),
    ("claude-opus-4-7", 5.0, 0.5, 6.25, 25.0),
    ("claude-opus-4-6", 5.0, 0.5, 6.25, 25.0),
    ("claude-sonnet-5-6", 2.0, 0.1, 2.5, 10.0),
    ("claude-sonnet-5-5", 2.0, 0.1, 2.5, 10.0),
    ("claude-sonnet-5", 2.0, 0.2, 2.5, 10.0),
    ("claude-sonnet-4-6", 3.0, 0.3, 3.75, 15.0),
    ("claude-haiku-5-5", 0.1, 0.01, 0.125, 0.5),
    // developers.openai.com/api/docs/pricing
    ("gpt-6.3-astra", 8.0, 0.4, 10.0, 40.0),
    ("gpt-6.2-astra", 8.0, 0.4, 10.0, 40.0),
    ("gpt-6-astra", 10.0, 1.0, 12.5, 50.0),
    ("gpt-6.2-sol", 2.0, 0.1, 2.5, 10.0),
    ("gpt-6.1-sol", 2.0, 0.1, 2.5, 10.0),
    ("gpt-6-sol", 2.0, 0.2, 2.5, 10.0),
    ("gpt-6.1-terra", 1.0, 0.05, 1.25, 5.0),
    ("gpt-6-luna", 0.1, 0.01, 0.125, 0.5),
    ("gpt-5.6-sol", 5.0, 0.5, 6.25, 30.0),
    ("gpt-5.6-terra", 2.0, 0.2, 2.5, 12.0),
    ("gpt-5.6-luna", 0.2, 0.02, 0.25, 1.2),
    ("gpt-5.5", 5.0, 0.5, 5.0, 30.0),
    ("gpt-5.4", 2.5, 0.25, 2.5, 15.0),
    ("gpt-5.4-mini", 0.75, 0.075, 0.75, 4.5),
    ("gpt-5.4-nano", 0.2, 0.02, 0.2, 1.25),
];

fn price(model: &str, prompt: u64) -> Option<Price> {
    // A model may be named with its date: gpt-6.2-sol-2026-10-01.
    let dated = |name: &str| {
        model
            .strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("-20"))
    };
    let (name, input, cached, cache_write, output) = *PRICES.iter().find(|p| dated(p.0))?;
    // Some charge more for a request with a long prompt.
    let (more, more_output) = match name {
        "claude-haiku-5-5" if prompt > 100_000 => (5.0, 5.0),
        n if n.starts_with("gpt-6") && prompt > 272_000 => (2.0, 1.5),
        _ => (1.0, 1.0),
    };
    Some(Price {
        input: input * more,
        cached: cached * more,
        cache_write: cache_write * more,
        output: output * more_output,
    })
}

/// US$ for one web search, the same at both providers.
const SEARCH: f64 = 0.01;

/// What one request cost in US$, or `None` if the model's price is not known.
pub fn cost(model: &str, u: &Usage) -> Option<f64> {
    let p = price(model, u.input)?;
    let plain = u.input.saturating_sub(u.cached + u.cache_write);
    Some(
        (plain as f64 * p.input
            + u.cached as f64 * p.cached
            + u.cache_write as f64 * p.cache_write
            + u.output as f64 * p.output)
            / 1e6
            + u.searches as f64 * SEARCH,
    )
}

/// Everything the chat has spent on this Mac, by provider, in `~/Kinokiln/chat-spending.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Spending(BTreeMap<Provider, Account>);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Account {
    total: f64,
    /// `month` is what was spent in `in_month`, a (year, month).
    month: f64,
    in_month: (i64, u32),
    credit: Option<Credit>,
}

/// The credit the person said they had, and what had been spent by then.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Credit {
    amount: f64,
    spent_before: f64,
    set_at: f64,
}

impl Spending {
    pub fn load(paths: &Paths) -> anyhow::Result<Self> {
        match std::fs::read(paths.chat_spending()) {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        crate::daemon::write_private(&paths.chat_spending(), &serde_json::to_vec_pretty(self)?)
    }

    pub fn add(&mut self, provider: Provider, cost: f64) {
        self.add_at(provider, cost, now());
    }

    fn add_at(&mut self, provider: Provider, cost: f64, at: f64) {
        let a = self.0.entry(provider).or_default();
        if a.in_month != year_month(at) {
            a.in_month = year_month(at);
            a.month = 0.0;
        }
        a.month += cost;
        a.total += cost;
    }

    /// The credit on the account now, as the person read it there. `None`: do not count.
    pub fn set_credit(&mut self, provider: Provider, amount: Option<f64>) -> Result<(), String> {
        if amount.is_some_and(|a| !(0.0..=1e7).contains(&a)) {
            return Err("enter the credit as an amount in US dollars, such as 100".into());
        }
        let a = self.0.entry(provider).or_default();
        a.credit = amount.map(|amount| Credit {
            amount,
            spent_before: a.total,
            set_at: now(),
        });
        Ok(())
    }

    pub fn view(&self, provider: Provider) -> Value {
        let a = self.0.get(&provider).cloned().unwrap_or_default();
        let current = a.in_month == year_month(now());
        json!({
            "provider": provider,
            "spent": a.total,
            "spent_this_month": if current { a.month } else { 0.0 },
            "credit": a.credit.map(|c| json!({
                "amount": c.amount,
                "left": (c.amount - (a.total - c.spent_before)).max(0.0),
                "set_at": c.set_at,
            })),
        })
    }
}

pub fn is_openrouter(to: &Active) -> bool {
    to.provider == Provider::Other
        && reqwest::Url::parse(&to.base_url)
            .is_ok_and(|u| u.host_str().is_some_and(|h| h == "openrouter.ai"))
}

/// OpenRouter's own figures: the account's if the key may see them, or else the key's.
pub async fn openrouter(to: &Active) -> Result<Value, String> {
    if let Ok(v) = super::openai::get(to, "credits").await
        && let Some(total) = v["data"]["total_credits"].as_f64()
    {
        let used = v["data"]["total_usage"].as_f64().unwrap_or(0.0);
        return Ok(json!({ "of": "account", "left": total - used, "used": used }));
    }
    let v = super::openai::get(to, "key").await?;
    Ok(json!({ "of": "key", "left": v["data"]["limit_remaining"], "used": v["data"]["usage"] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, cached: u64, cache_write: u64, output: u64) -> Usage {
        Usage {
            input,
            cached,
            cache_write,
            output,
            ..Default::default()
        }
    }

    fn close(a: Option<f64>, b: f64) {
        let a = a.unwrap();
        assert!((a - b).abs() < 1e-9, "{a} is not {b}");
    }

    #[test]
    fn each_kind_of_token_has_its_price() {
        let u = usage(1_000_000, 500_000, 100_000, 10_000);
        close(cost("claude-opus-5-6", &u), 1.6 + 0.1 + 0.5 + 0.2);
        close(
            cost("gpt-6.2-sol-2026-10-01", &usage(100_000, 0, 0, 0)),
            0.2,
        );
        assert_eq!(cost("gpt-9", &u), None);
        assert_eq!(cost("gpt-5.4-pro", &u), None, "not the price of gpt-5.4");
    }

    #[test]
    fn long_prompts_can_cost_more() {
        close(cost("claude-haiku-5-5", &usage(100_000, 0, 0, 0)), 0.01);
        close(cost("claude-haiku-5-5", &usage(200_000, 0, 0, 0)), 0.1);
        close(
            cost("gpt-6-luna", &usage(300_000, 0, 0, 100_000)),
            0.06 + 0.075,
        );
    }

    #[test]
    fn credit_counts_down_from_when_it_was_entered() {
        let mut s = Spending::default();
        s.add(Provider::Claude, 7.0);
        s.set_credit(Provider::Claude, Some(100.0)).unwrap();
        s.add(Provider::Claude, 2.5);
        s.add(Provider::Openai, 1.0);
        let v = s.view(Provider::Claude);
        assert_eq!(v["credit"]["left"], 97.5);
        assert_eq!(v["spent"], 9.5);
        assert_eq!(v["spent_this_month"], 9.5);
        s.add(Provider::Claude, 200.0);
        assert_eq!(s.view(Provider::Claude)["credit"]["left"], 0.0);
        s.set_credit(Provider::Claude, None).unwrap();
        assert!(s.view(Provider::Claude)["credit"].is_null());
        for bad in [-1.0, f64::NAN, 1e9] {
            assert!(s.set_credit(Provider::Claude, Some(bad)).is_err());
        }
    }

    #[test]
    fn a_new_month_starts_at_nothing() {
        let mut s = Spending::default();
        s.add_at(Provider::Claude, 5.0, 0.0);
        assert_eq!(s.view(Provider::Claude)["spent_this_month"], 0.0);
        s.add(Provider::Claude, 1.0);
        assert_eq!(s.view(Provider::Claude)["spent_this_month"], 1.0);
        assert_eq!(s.view(Provider::Claude)["spent"], 6.0);
    }
}
