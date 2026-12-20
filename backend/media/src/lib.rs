//! Zircon's media watcher: finds inserted and removed drives (udisks2, or a watched folder in
//! development) and says what each one is. What a medium *is* comes from `novadisc-media`
//! (`docs/disc-format.md`); this crate adds the console's own kind of medium, an
//! update drive.

pub mod dirwatch;
pub mod udisks;

use std::path::{Path, PathBuf};

pub use novadisc_media::manifest;
pub use novadisc_media::{CardManifest, GameManifest, Launch, ManifestProblem, Platform};
pub use novadisc_media::{copy, game_id, hash, time, uuid};

/// The folder of a medium that holds update packages, relative to the medium root.
pub const UPDATES_DIR: &str = "updates";
/// The extension of update packages (`docs/repository-format.md`).
pub const PACK_EXTENSION: &str = "hpkg";

/// Whether `root` holds update packages: `updates/*.hpkg`, hidden files aside. That is all
/// it takes to be an update drive; there is no index or marker file.
pub fn has_packs(root: &Path) -> bool {
    std::fs::read_dir(root.join(UPDATES_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            !name.starts_with('.')
                && Path::new(&name)
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case(PACK_EXTENSION))
        })
}

/// A mounted medium the shell cares about.
#[derive(Debug, Clone)]
pub struct Medium {
    /// Stable key for this insertion (udisks object path, or the folder in dev mode).
    pub key: String,
    /// Human-readable device name (`/dev/sdb1`, or the folder).
    pub device: String,
    pub root: PathBuf,
    pub read_only: bool,
    /// A disc in an optical drive: slow to read, and the only kind that starts a game.
    pub disc: bool,
    /// A folder standing in for a drive (development, tests): any filesystem will do, so a
    /// card in one needn't be btrfs.
    pub dev_folder: bool,
    pub kind: MediumKind,
}

/// A removable USB drive as a whole device (not one of its partitions): what the save manager
/// offers to erase and format as a memory card, whatever is on it (a blank stick, a live-system
/// installer, a card of another system).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDrive {
    /// The drive's udisks object path: stable while it is plugged in.
    pub key: String,
    /// The whole-disk block device's udisks object path (what gets repartitioned).
    pub block: String,
    /// The udisks object paths of everything on it that has a block device of its own
    /// (partitions), which must be unmounted before it is erased.
    pub children: Vec<String>,
    /// `/dev/sdb`.
    pub device: String,
    /// "Vendor Model" as the drive reports it, or `USB drive`.
    pub model: String,
    pub size_bytes: u64,
    /// What is on it, one line per filesystem: `Bazzite (iso9660)`; empty when it is blank.
    pub contents: Vec<String>,
}

/// What the console calls a disc an external player plays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoHeader {
    /// A made-up UUID, the same for every copy of the disc.
    pub id: String,
    pub title: String,
}

/// What a medium is: the standard's kinds, plus Zircon's update drive.
#[derive(Debug, Clone)]
// Media events are rare; boxing would buy nothing.
#[allow(clippy::large_enum_variant)]
pub enum MediumKind {
    /// Has `novadisc.toml`; the manifest, or why it can't be used.
    Game(Result<GameManifest, ManifestProblem>),
    /// A disc without our manifest that an external player plays, such as a film on Blu-ray.
    /// [`classify`] never says so (it is `Other` there): the console does, when it has the player.
    Video(VideoHeader),
    /// Has `card.toml`.
    Card(Result<CardManifest, ManifestProblem>),
    /// None of those, but update packages in `/updates/` (a Zircon update drive).
    Updates,
    /// Nothing of ours: a plain drive the console ignores.
    Other,
}

#[derive(Debug, Clone)]
// Media events are rare; boxing would buy nothing.
#[allow(clippy::large_enum_variant)]
pub enum MediaEvent {
    Inserted(Medium),
    /// The medium with this key is gone (pulled, ejected or unmounted).
    Removed {
        key: String,
    },
    /// An optical drive got a disc (`true`), before its filesystem is read and mounted, which
    /// takes a while; or lost it (`false`). `drive` names the drive.
    Disc {
        drive: String,
        present: bool,
    },
    /// A removable USB drive that can be erased and formatted as a memory card; sent again when
    /// what is on it changes.
    UsbDrive(UsbDrive),
    /// The USB drive with this key is gone.
    UsbDriveGone {
        key: String,
    },
}

/// Looks at a filesystem root: the standard's media (in its order), an update drive, or
/// something else. `None` only when `root` isn't a readable folder.
pub fn classify(root: &Path) -> Option<MediumKind> {
    use novadisc_media::MediumKind as K;
    match novadisc_media::classify(root)? {
        K::Game(g) => Some(MediumKind::Game(g)),
        K::Card(c) => Some(MediumKind::Card(c)),
        K::Other if has_packs(root) => Some(MediumKind::Updates),
        K::Other => Some(MediumKind::Other),
    }
}

/// Whether `path` is on a btrfs filesystem (a folder that doesn't exist yet counts as the
/// nearest existing one above it). Memory cards are btrfs; a `card.toml` anywhere else isn't a
/// memory card.
pub fn is_btrfs(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    /// `BTRFS_SUPER_MAGIC`.
    const MAGIC: i64 = 0x9123_683E;
    let mut path = path;
    while !path.exists() {
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => path = p,
            _ => break,
        }
    }
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    unsafe { libc::statfs(c.as_ptr(), &mut st) == 0 && st.f_type as i64 == MAGIC }
}

/// Whether a directory can be written (for media with a writable flag we don't know).
pub fn dir_writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_update_drives_and_standard_media() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(classify(dir.path()), Some(MediumKind::Other)));
        std::fs::create_dir_all(dir.path().join("updates")).unwrap();
        std::fs::write(dir.path().join("updates/._x.hpkg"), "").unwrap();
        std::fs::write(dir.path().join("updates/notes.txt"), "").unwrap();
        assert!(matches!(classify(dir.path()), Some(MediumKind::Other)));
        std::fs::write(dir.path().join("updates/a.hpkg"), "").unwrap();
        assert!(matches!(classify(dir.path()), Some(MediumKind::Updates)));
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
        assert!(matches!(
            classify(dir.path()),
            Some(MediumKind::Game(Err(ManifestProblem::OldFormat)))
        ));
    }
}
