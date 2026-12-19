//! Where Zircon keeps its data, cache, state and run files.

use std::path::PathBuf;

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
