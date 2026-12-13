//! Where Zircon keeps its data, cache, state and run files, and the one-time move of the
//! folders it had before the rename from `opendisc` to `zircon`.

use std::io;
use std::path::{Path, PathBuf};

/// The name Zircon's folders had before the rename.
const OLD_NAME: &str = "opendisc";
const NAME: &str = "zircon";

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
}

/// `$XDG_DATA_HOME/zircon` (else `~/.local/share/zircon`): staging, the internal card,
/// installed games, themes.
pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join(NAME)
}

/// `$XDG_CACHE_HOME/zircon` (else `~/.cache/zircon`): each game's cache dir.
pub fn cache_dir() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache").join(NAME)
}

/// `$XDG_STATE_HOME/zircon` (else `~/.local/state/zircon`): the video player's resume state.
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join(NAME)
}

/// `$XDG_RUNTIME_DIR/zircon`: control sockets, game configs, game dir links. Unix socket paths
/// are limited to 108 bytes, so keep it short.
pub fn run_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(NAME)
}

/// Renames `old` to `new` when `old` is a folder and `new` doesn't exist. Returns whether it
/// moved anything. Never merges and never overwrites.
pub fn migrate(old: &Path, new: &Path) -> io::Result<bool> {
    if !old.is_dir() || new.exists() {
        return Ok(false);
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(old, new)?;
    Ok(true)
}

/// The same folder under its old name next to `new` (`.../zircon` -> `.../opendisc`).
fn old_sibling(new: &Path) -> PathBuf {
    new.with_file_name(OLD_NAME)
}

/// Moves the old data, cache, state and run folders to their Zircon names, once (a folder is
/// only moved when the new one doesn't exist yet). Call it at start-up, before anything reads
/// them. Returns the folders moved, for the log.
pub fn migrate_all() -> Vec<PathBuf> {
    [data_dir(), cache_dir(), state_dir(), run_dir()]
        .into_iter()
        .filter(|new| matches!(migrate(&old_sibling(new), new), Ok(true)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_the_old_folder_once_and_never_over_a_new_one() {
        let t = tempfile::tempdir().unwrap();
        let old = t.path().join("share/opendisc");
        let new = t.path().join("share/zircon");
        std::fs::create_dir_all(old.join("themes")).unwrap();
        std::fs::write(old.join("themes/x"), "1").unwrap();
        assert_eq!(old_sibling(&new), old);
        assert!(migrate(&old, &new).unwrap());
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(new.join("themes/x")).unwrap(), "1");
        // Nothing left to move.
        assert!(!migrate(&old, &new).unwrap());
        // An existing new folder is never touched: the old one stays where it is.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("y"), "2").unwrap();
        assert!(!migrate(&old, &new).unwrap());
        assert!(old.join("y").exists() && !new.join("y").exists());
    }
}
