//! Small helpers shared by the update code: this console's CPU and the shape of a package id.

/// This console's CPU, in package `arch` names.
pub fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

/// A package id: `[a-z0-9][a-z0-9._-]*`, at most 64 characters.
pub fn is_valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}
