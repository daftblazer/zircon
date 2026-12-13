//! Relative paths taken from manifests or games. They are untrusted input.

use std::path::{Component, Path};

/// True when `p` is a non-empty relative path that stays inside the directory it is joined to:
/// `/`-separated, no `..`, no leading `/`, no backslashes or NUL bytes.
pub fn is_safe_relative(p: &str) -> bool {
    if p.is_empty() || p.contains('\\') || p.contains('\0') {
        return false;
    }
    let path = Path::new(p);
    path.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && path.components().any(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_paths() {
        for ok in ["rom.z64", "game/rom.z64", "./a", "a/./b"] {
            assert!(is_safe_relative(ok), "{ok}");
        }
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a\\b", ".", "a\0b"] {
            assert!(!is_safe_relative(bad), "{bad:?}");
        }
    }
}
