//! Rollback markers on installed versions (see "When updates happen" in
//! `docs/repository-format.md`): `.unproven` until a game reaches `ready` with it, `.failed` when
//! one didn't start with it. Failed versions are skipped when choosing a theme or system.

use std::path::Path;

use crate::version::dotted_cmp;

pub const UNPROVEN: &str = ".unproven";
pub const FAILED: &str = ".failed";

pub fn is_unproven(dir: &Path) -> bool {
    dir.join(UNPROVEN).exists()
}

pub fn is_failed(dir: &Path) -> bool {
    dir.join(FAILED).exists()
}

/// A game didn't start with this new version: from now on the previous one is used.
pub fn mark_failed(dir: &Path) {
    if is_unproven(dir) {
        let _ = std::fs::write(dir.join(FAILED), "");
    }
}

/// A game reached `ready` with this version: it stays, with the newest older version kept as the
/// fallback, and older ones beyond that are removed.
pub fn mark_proven(dir: &Path) {
    if !is_unproven(dir) {
        return;
    }
    let _ = std::fs::remove_file(dir.join(UNPROVEN));
    let (Some(parent), Some(mine)) = (dir.parent(), dir.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut older: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .filter(|(v, _)| !v.starts_with('.') && dotted_cmp(v, mine).is_lt())
        .collect();
    older.sort_by(|a, b| dotted_cmp(&b.0, &a.0));
    // Keep the newest older one that works; remove the rest.
    let keep = older.iter().position(|(_, p)| !is_failed(p));
    for (i, (_, p)) in older.iter().enumerate() {
        if Some(i) != keep {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proven_keeps_one_previous() {
        let t = tempfile::tempdir().unwrap();
        for v in ["1.0.0", "1.1.0", "1.2.0", "2.0.0"] {
            std::fs::create_dir_all(t.path().join(v)).unwrap();
        }
        std::fs::write(t.path().join("1.2.0").join(FAILED), "").unwrap();
        let new = t.path().join("2.0.0");
        std::fs::write(new.join(UNPROVEN), "").unwrap();
        mark_failed(&t.path().join("1.0.0")); // not unproven: no effect
        assert!(!is_failed(&t.path().join("1.0.0")));
        mark_proven(&new);
        assert!(!is_unproven(&new));
        let mut left: Vec<_> = std::fs::read_dir(t.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        // 1.2.0 failed, so 1.1.0 is the fallback.
        assert_eq!(left, ["1.1.0", "2.0.0"]);
    }
}
