//! The console's players for discs that aren't games: the built-in video player (an Open Video
//! Disc) and a small table of external players for discs recognised by their files. A player is
//! one program started like a game that speaks the console protocol, with the disc's content as
//! its `--game-dir`. Nothing more is built here on purpose.

use std::path::{Path, PathBuf};

/// Zircon's own player for NovaDisc video discs (`video/player`).
pub const VIDEO: &str = "zircon-video";

/// An external player and the files that say a disc is one it plays.
struct External {
    binary: &'static str,
    /// Every one of these must exist on the disc.
    probes: &'static [&'static str],
}

/// Discs without our manifest that an installed player can play.
const EXTERNAL: &[External] = &[External {
    binary: "zircon-bluray",
    probes: &["BDMV/index.bdmv"],
}];

/// The player program `binary` in `dirs` (each a folder holding player programs), if installed.
pub fn find(dirs: &[PathBuf], binary: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(binary)).find(|p| p.is_file())
}

/// An installed external player whose probe files all exist on `root`.
pub fn probe(dirs: &[PathBuf], root: &Path) -> Option<(PathBuf, &'static [&'static str])> {
    EXTERNAL
        .iter()
        .filter(|e| e.probes.iter().all(|p| root.join(p).exists()))
        .find_map(|e| find(dirs, e.binary).map(|p| (p, e.probes)))
}

/// Where players are looked for by default: `<data>/players`, then the folder holding the
/// console's own binary, then `<prefix>/lib/zircon/players` (the appliance image).
pub fn default_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data_dir.join("players")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.to_path_buf());
        if let Some(prefix) = bin.parent() {
            dirs.push(prefix.join("lib/zircon/players"));
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_players_and_probes_discs() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, disc) = (vec![t.path().join("players")], t.path().join("disc"));
        std::fs::create_dir_all(&dirs[0]).unwrap();
        std::fs::create_dir_all(disc.join("BDMV")).unwrap();
        assert!(find(&dirs, VIDEO).is_none());
        assert!(probe(&dirs, &disc).is_none());
        std::fs::write(dirs[0].join("zircon-bluray"), "").unwrap();
        // The player is there but the disc has no index yet.
        assert!(probe(&dirs, &disc).is_none());
        std::fs::write(disc.join("BDMV/index.bdmv"), "").unwrap();
        assert_eq!(
            probe(&dirs, &disc).unwrap().0,
            dirs[0].join("zircon-bluray")
        );
    }
}
