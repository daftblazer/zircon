//! NovaDisc media (`docs/disc-format.md`): the game disc manifest (`novadisc.toml`), memory
//! cards (`card.toml`), recognising a medium, disc kit recipes and file hashes.

pub mod card;
pub mod copy;
pub mod game_id;
pub mod hash;
pub mod manifest;
pub mod recipe;
pub mod time;
pub mod uuid;

use std::path::Path;

pub use card::CardManifest;
pub use game_id::GameId;
pub use manifest::{GameManifest, Launch, ManifestProblem, Platform, VideoHeader};

/// Largest manifest file read from a medium (they are untrusted input).
pub const MAX_MANIFEST: u64 = 1 << 20;

/// What a medium is, with its manifest or the reason it can't be used.
#[derive(Debug, Clone)]
// Media are rare; boxing would buy nothing.
#[allow(clippy::large_enum_variant)]
pub enum MediumKind {
    /// Has `novadisc.toml`.
    Game(Result<GameManifest, ManifestProblem>),
    /// Has `/NDISC/disc.json`.
    Video(Result<VideoHeader, ManifestProblem>),
    /// Has `card.toml`.
    Card(Result<CardManifest, ManifestProblem>),
    /// Nothing of ours: a player must ignore it.
    Other,
}

/// Looks at a filesystem root: a game disc, a video disc, a card, or something else (`Other`).
/// A medium with several markers is read in that order. `None` only when `root` isn't a
/// readable folder.
pub fn classify(root: &Path) -> Option<MediumKind> {
    if root.join(manifest::GAME_MANIFEST).is_file() {
        Some(MediumKind::Game(GameManifest::load(root)))
    } else if root.join(manifest::VIDEO_MANIFEST).is_file() {
        Some(MediumKind::Video(VideoHeader::load(root)))
    } else if root.join("card.toml").is_file() {
        Some(MediumKind::Card(CardManifest::load(root)))
    } else if std::fs::read_dir(root).is_ok() {
        Some(MediumKind::Other)
    } else {
        None
    }
}

/// Reads a small text file from a medium, refusing anything over [`MAX_MANIFEST`].
pub(crate) fn read_small(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut s = String::new();
    f.take(MAX_MANIFEST + 1).read_to_string(&mut s)?;
    if s.len() as u64 > MAX_MANIFEST {
        return Err(std::io::Error::other("file is too big"));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_media() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(classify(dir.path()), Some(MediumKind::Other)));
        std::fs::write(
            dir.path().join("card.toml"),
            "format = 0\nid = \"x\"\nname = \"n\"",
        )
        .unwrap();
        assert!(matches!(
            classify(dir.path()),
            Some(MediumKind::Card(Err(_)))
        ));
        std::fs::write(dir.path().join("novadisc.toml"), "format = 0\n").unwrap();
        // Game beats card; an old manifest is reported, not skipped.
        assert!(matches!(
            classify(dir.path()),
            Some(MediumKind::Game(Err(ManifestProblem::OldFormat)))
        ));
        assert!(classify(&dir.path().join("nope")).is_none());
    }
}
