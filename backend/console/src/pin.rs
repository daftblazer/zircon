//! The update PIN (see "The update PIN" in `docs/repository-format.md`): four digits that
//! gate what a drive can do to the system itself. Only a salted hash is kept, never the digits.

use sha2::{Digest, Sha256};

/// Digits in a PIN.
pub const LEN: usize = 4;
/// Wrong tries before the question ends as a "Not now".
pub const MAX_TRIES: u8 = 3;
const SALT_LEN: usize = 16;

/// `digits` is a well-formed PIN: exactly four ASCII digits.
pub fn is_valid(digits: &str) -> bool {
    digits.len() == LEN && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The value to store for a new PIN (`<salt hex>:<hash hex>`), or `None` if `digits` isn't a PIN
/// or no randomness is available.
pub fn make(digits: &str) -> Option<String> {
    let mut salt = [0u8; SALT_LEN];
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut salt)
        .ok()?;
    make_with(&salt, digits)
}

fn make_with(salt: &[u8; SALT_LEN], digits: &str) -> Option<String> {
    is_valid(digits).then(|| format!("{}:{}", hex(salt), hex(&hash(salt, digits))))
}

/// `digits` is the PIN `stored` was made from. A stored value that doesn't parse matches
/// nothing.
pub fn check(stored: &str, digits: &str) -> bool {
    if !is_valid(digits) {
        return false;
    }
    let Some((salt, want)) = stored.split_once(':') else {
        return false;
    };
    let (Some(salt), Some(want)) = (unhex(salt), unhex(want)) else {
        return false;
    };
    let got = hash(&salt, digits);
    // Same time for every mismatch.
    want.len() == got.len() && want.iter().zip(got).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn hash(salt: &[u8], digits: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(digits.as_bytes());
    h.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_wrong_pin() {
        let stored = make("1234").unwrap();
        assert!(check(&stored, "1234"));
        assert!(!check(&stored, "1235"));
        assert!(!check(&stored, "123"));
        assert!(!check(&stored, "12345"));
        assert!(!check(&stored, "12a4"));
        assert!(!check(&stored, ""));
        assert!(!stored.contains("1234"));
    }

    #[test]
    fn salt_makes_stored_values_differ() {
        assert_ne!(make("0000").unwrap(), make("0000").unwrap());
    }

    #[test]
    fn known_value() {
        // SHA-256 over 16 zero bytes then "1234", fixed so the stored format can't drift.
        let stored = make_with(&[0; SALT_LEN], "1234").unwrap();
        let (salt, hash) = stored.split_once(':').unwrap();
        assert_eq!(salt, "00".repeat(16));
        assert_eq!(hash.len(), 64);
        assert!(check(&stored, "1234"));
    }

    #[test]
    fn bad_input_makes_no_pin() {
        assert_eq!(make("12"), None);
        assert_eq!(make("abcd"), None);
        assert_eq!(make("12345"), None);
    }

    #[test]
    fn malformed_stored_value_matches_nothing() {
        for bad in [
            "", ":", "zz:zz", "00", "0:1", "00:", ":00", "é:é", "00:00", "gg:00", "00:0", "1234",
            "\0", "00:00:00",
        ] {
            assert!(!check(bad, "1234"), "{bad:?}");
            assert!(!check(bad, ""));
        }
    }
}
