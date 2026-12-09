//! Memory policy: how much the workers may use right now, which idle ones to unload to
//! make room, and how long an idle one may stay. Pure functions over readings from
//! `sysmem`, so the runner's decisions can be tested without a model or a busy machine.
//!
//! The aim is to keep `memory_reserve_gb` of memory available to macOS and the user's
//! other apps at all times, instead of filling a fixed budget regardless of what else is
//! running.

use std::time::Duration;

use crate::config::Config;
use crate::sysmem::{Pressure, SystemMemory};

/// What all workers together may hold right now, in GB.
///
/// It is everything macOS can give without squeezing other apps (what is available now
/// plus what the workers already hold), less the reserve, and never above the configured
/// ceiling. Without readings it is the ceiling.
pub fn budget_gb(cfg: &Config, sys: Option<&SystemMemory>, held_gb: f64) -> f64 {
    match sys {
        Some(s) => cfg
            .memory_budget_gb
            .min(s.available_gb + held_gb - cfg.memory_reserve_gb)
            .max(0.0),
        None => cfg.memory_budget_gb,
    }
}

/// Which idle workers to unload so a job that peaks at `peak_gb` fits in `budget_gb`.
///
/// `others` are the loaded workers the job does not use, least recently used first, with
/// what each holds. Unloading one does not change the budget: what it held becomes
/// available instead. Returns ids in unload order; if the job does not fit even alone,
/// that is all of them.
pub fn evictions(budget_gb: f64, peak_gb: f64, others: &[(String, f64)]) -> Vec<String> {
    let mut kept: f64 = others.iter().map(|(_, held)| held).sum();
    let mut out = Vec::new();
    for (id, held) in others {
        if kept + peak_gb <= budget_gb {
            break;
        }
        out.push(id.clone());
        kept -= held;
    }
    out
}

/// How long an idle worker may stay loaded.
///
/// Normally the global TTL (or the engine's own, if shorter). Once macOS starts
/// compressing memory an idle model is the cheapest thing to give back, so the TTL drops
/// to `pressure_idle_ttl_s`; at critical pressure idle workers go at once.
pub fn idle_ttl(cfg: &Config, engine_ttl: Option<Duration>, pressure: Pressure) -> Duration {
    let global = Duration::from_secs(cfg.idle_ttl_s);
    let base = engine_ttl.unwrap_or(global).min(global);
    match pressure {
        Pressure::Normal => base,
        Pressure::Warn => base.min(Duration::from_secs(cfg.pressure_idle_ttl_s)),
        Pressure::Critical => Duration::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            memory_budget_gb: 26.0,
            memory_reserve_gb: 3.0,
            idle_ttl_s: 600,
            pressure_idle_ttl_s: 60,
            ..Config::default()
        }
    }

    fn sys(available_gb: f64) -> SystemMemory {
        SystemMemory {
            total_gb: 36.0,
            available_gb,
            pressure: Pressure::Normal,
            swap_used_gb: 0.0,
        }
    }

    fn others(list: &[(&str, f64)]) -> Vec<(String, f64)> {
        list.iter().map(|(id, gb)| (id.to_string(), *gb)).collect()
    }

    #[test]
    fn budget_follows_what_is_available_and_keeps_the_reserve() {
        let c = cfg();
        // A quiet machine: the ceiling applies.
        assert_eq!(budget_gb(&c, Some(&sys(30.0)), 0.0), 26.0);
        // Other apps took most of it: only what is left, less the reserve.
        assert_eq!(budget_gb(&c, Some(&sys(15.0)), 0.0), 12.0);
        // Memory the workers already hold counts as theirs to reuse.
        assert_eq!(budget_gb(&c, Some(&sys(5.0)), 10.0), 12.0);
        // Never negative, and the ceiling when macOS gives no readings.
        assert_eq!(budget_gb(&c, Some(&sys(1.0)), 0.0), 0.0);
        assert_eq!(budget_gb(&c, None, 4.0), 26.0);
    }

    #[test]
    fn evicts_least_recently_used_until_the_job_fits() {
        let loaded = others(&[("old", 5.0), ("mid", 4.0), ("new", 6.0)]);
        // Fits beside everything.
        assert!(evictions(26.0, 10.0, &loaded).is_empty());
        // One unload is enough: 4 + 6 + 12 <= 22.
        assert_eq!(evictions(22.0, 12.0, &loaded), ["old"]);
        // Needs two.
        assert_eq!(evictions(19.0, 12.0, &loaded), ["old", "mid"]);
        // Does not fit even alone: everything goes, and the caller loads anyway.
        assert_eq!(evictions(10.0, 12.0, &loaded), ["old", "mid", "new"]);
        assert!(evictions(10.0, 12.0, &[]).is_empty());
    }

    #[test]
    fn idle_ttl_shortens_under_pressure() {
        let c = cfg();
        let s = Duration::from_secs;
        assert_eq!(idle_ttl(&c, None, Pressure::Normal), s(600));
        assert_eq!(idle_ttl(&c, Some(s(30)), Pressure::Normal), s(30));
        // An engine cannot ask for longer than the global TTL.
        assert_eq!(idle_ttl(&c, Some(s(900)), Pressure::Normal), s(600));
        assert_eq!(idle_ttl(&c, None, Pressure::Warn), s(60));
        assert_eq!(idle_ttl(&c, Some(s(30)), Pressure::Warn), s(30));
        assert_eq!(idle_ttl(&c, None, Pressure::Critical), Duration::ZERO);
    }
}
