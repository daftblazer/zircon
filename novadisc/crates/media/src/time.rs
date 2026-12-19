//! UTC timestamps as TOML datetimes, without a date library.

use std::time::{SystemTime, UNIX_EPOCH};

/// Now, as an RFC 3339 UTC TOML datetime (`2026-11-02T18:30:00Z`).
pub fn now() -> toml::value::Datetime {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    from_unix(secs)
}

pub fn from_unix(secs: u64) -> toml::value::Datetime {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
    .parse()
    .expect("valid datetime")
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_dates() {
        assert_eq!(from_unix(0).to_string(), "1970-01-01T00:00:00Z");
        assert_eq!(from_unix(951_782_400).to_string(), "2000-02-29T00:00:00Z");
        assert_eq!(from_unix(1_793_644_200).to_string(), "2026-11-02T18:30:00Z");
    }
}
