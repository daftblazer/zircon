//! Just enough UUID handling: validate, normalise to lowercase, make a random (v4) one.

use std::io::Read;

/// The lowercase form of `s` if it is a UUID (`8-4-4-4-12` hex digits, any version).
pub fn normalize(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() != 36 {
        return None;
    }
    for (i, &c) in b.iter().enumerate() {
        let dash = matches!(i, 8 | 13 | 18 | 23);
        if dash != (c == b'-') || (!dash && !c.is_ascii_hexdigit()) {
            return None;
        }
    }
    Some(s.to_ascii_lowercase())
}

/// A random version 4 UUID, lowercase.
pub fn new_v4() -> String {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .expect("reading /dev/urandom");
    b[6] = (b[6] & 0x0f) | 0x40;
    format(b)
}

/// A name-based (version 5 style) UUID from the first 16 bytes of a SHA-1: the same input always
/// gives the same id (media without a manifest, docs/core-protocol.md "Probes").
pub fn from_sha1(digest: &[u8; 20]) -> String {
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    format(b)
}

fn format(mut b: [u8; 16]) -> String {
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_generates() {
        assert_eq!(
            normalize("7F3C2A1E-9D4B-4C55-8E21-0B6F3A9D1C77").as_deref(),
            Some("7f3c2a1e-9d4b-4c55-8e21-0b6f3a9d1c77")
        );
        for bad in [
            "",
            "7f3c2a1e9d4b4c558e210b6f3a9d1c77",
            "7f3c2a1e-9d4b-4c55-8e21-0b6f3a9d1c7g",
            "../../etc/passwd-aaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(normalize(bad).is_none(), "{bad}");
        }
        let a = new_v4();
        assert!(normalize(&a).is_some());
        assert_eq!(&a[14..15], "4");
        assert_ne!(a, new_v4());
    }
}
