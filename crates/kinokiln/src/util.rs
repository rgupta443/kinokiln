use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch.
pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn new_job_id() -> String {
    format!("j_{}", ulid::Ulid::generate().to_string().to_lowercase())
}

pub fn new_asset_id() -> String {
    format!("a_{}", ulid::Ulid::generate().to_string().to_lowercase())
}

/// One agent's run of the MCP server.
pub fn new_session_id() -> String {
    format!("s_{}", ulid::Ulid::generate().to_string().to_lowercase())
}

/// Random hex token from the OS RNG.
pub fn random_token() -> std::io::Result<String> {
    use std::io::Read;
    let mut buf = [0u8; 24];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(hex::encode(buf))
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let t: String = s.chars().take(max).collect();
    format!("{t}…")
}

pub fn random_u64() -> u64 {
    use std::io::Read;
    let mut buf = [0u8; 8];
    match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)) {
        Ok(()) => u64::from_le_bytes(buf),
        Err(_) => now().to_bits(),
    }
}

/// (year, month) in UTC for a Unix timestamp. Used to shard the asset directory.
pub fn year_month(ts: f64) -> (i64, u32) {
    // Howard Hinnant's civil_from_days.
    let days = (ts / 86_400.0).floor() as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_month_known_dates() {
        assert_eq!(year_month(0.0), (1970, 1));
        // 2026-11-29T00:00:00Z
        assert_eq!(year_month(1_795_910_400.0), (2026, 11));
        // 2024-02-29T12:00:00Z (leap day)
        assert_eq!(year_month(1_709_208_000.0), (2024, 2));
    }

    #[test]
    fn ids_are_prefixed_and_unique() {
        let a = new_job_id();
        let b = new_job_id();
        assert!(a.starts_with("j_") && a.len() == 28);
        assert_ne!(a, b);
    }
}
