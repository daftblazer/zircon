//! Installing games (`docs/zircon.md`, "Installs"): the first time a disc is inserted its
//! `game/` folder is copied to the console's storage; later inserts of the same disc start the
//! game from there at once. An install is marked complete only when every file is in, with a
//! fingerprint of the disc it came from: the manifest's bytes plus every `game/` path and size.
//! A disc with another fingerprint is installed again; a failed or cancelled install leaves
//! nothing behind. A game laid out in parts has its own way in ([`InParts`]).
//!
//! [`Overlay`] is the writable layer a Windows game's folder gets (its changes ride the save).
//! Nothing here knows about the console: it gets folders and ids.

mod overlay;
mod parts;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub use overlay::Overlay;
pub use parts::{InParts, parts_fingerprint};
use serde::{Deserialize, Serialize};

/// Test hook (`ZIRCON_TEST_DISC_MBPS=<n>`): reads from a disc are slowed to n MB/s to stand in
/// for a slow drive.
pub const TEST_DISC_MBPS: &str = "ZIRCON_TEST_DISC_MBPS";

/// How much storage must stay free after an install (the console's own updates, saves, caches).
pub const KEEP_FREE: u64 = 2 << 30;

const MARK: &str = "install.toml";
const GAME: &str = "game";
const PARTIAL: &str = "partial";

/// `<id>/install.toml`: written last, so its presence means the install is complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    title: String,
    fingerprint: String,
    bytes: u64,
}

/// An installed game, as the Storage page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub title: String,
    pub bytes: u64,
    /// Not so: a set that still needs a disc.
    pub complete: bool,
}

/// How far an install is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("not enough room on this console to install the game ({need} bytes needed)")]
    NoRoom { need: u64 },
    #[error("can't read {path} from the disc: {source}")]
    Read { path: String, source: io::Error },
    #[error("can't write {path}: {source}")]
    Write { path: String, source: io::Error },
    #[error("can't unpack {path} from the disc: {why}")]
    Unpack { path: String, why: String },
    #[error("the disc's game is put together wrongly: {what}")]
    Broken { what: String },
    #[error("the disc was removed")]
    Cancelled,
}

/// The folder of installs, `<data>/installs`.
#[derive(Debug, Clone)]
pub struct Installs {
    root: PathBuf,
}

impl Installs {
    pub fn new(data_dir: &Path) -> Self {
        Installs {
            root: data_dir.join("installs"),
        }
    }

    /// `<root>/<id>/game`: where an installed game's files are.
    pub fn game_dir(&self, id: &str) -> PathBuf {
        self.root.join(id).join(GAME)
    }

    fn mark(&self, id: &str) -> Option<Mark> {
        toml::from_str(&fs::read_to_string(self.root.join(id).join(MARK)).ok()?).ok()
    }

    /// Whether `id` is installed completely from a disc with this fingerprint.
    pub fn is_current(&self, id: &str, fingerprint: &str) -> bool {
        self.mark(id).is_some_and(|m| m.fingerprint == fingerprint)
    }

    /// Every install, by title: the complete ones, and sets that still need a disc. A new build
    /// of an installed set that isn't complete yet counts with the old one.
    pub fn list(&self) -> Vec<Installed> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let suffix = format!(".{PARTIAL}");
        let mut out: Vec<Installed> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                if let Some(id) = name.strip_suffix(&suffix) {
                    let s = self.state(id).filter(|_| self.mark(id).is_none())?;
                    return Some(Installed {
                        id: id.into(),
                        title: s.title,
                        bytes: s.bytes,
                        complete: false,
                    });
                }
                let m = self.mark(&name)?;
                Some(Installed {
                    bytes: m.bytes + self.state(&name).map_or(0, |s| s.bytes),
                    id: name,
                    title: m.title,
                    complete: true,
                })
            })
            .collect();
        out.sort_by_key(|i| i.title.to_lowercase());
        out
    }

    /// Removes an install (and anything half-written under its name).
    pub fn delete(&self, id: &str) -> io::Result<()> {
        // The id names a folder: never let it climb out of the installs folder.
        if id.is_empty() || id.contains('/') || id.starts_with('.') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "bad install id",
            ));
        }
        for dir in [self.root.join(id), self.partial(id)] {
            remove_tree(&dir)?;
        }
        Ok(())
    }

    fn partial(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.{PARTIAL}"))
    }

    /// Removes installs cut short by a crash or a power cut. A set that has parts of its game in
    /// is kept: it goes on when one of its discs is inserted.
    pub fn sweep_partials(&self) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(&format!(".{PARTIAL}"))
                && self.state(id).is_none()
            {
                let _ = remove_tree(&e.path());
            }
        }
    }

    /// Copies `<disc>/game/` to `<root>/<id>/game/`, replacing an earlier install of the same
    /// game. Blocking: call it off the async runtime. `progress` is called as bytes arrive;
    /// `cancel` is looked at between chunks (the disc was pulled). On any failure nothing is
    /// left, and an earlier install stays as it was.
    pub fn install(
        &self,
        id: &str,
        title: &str,
        disc: &Path,
        fingerprint: &str,
        progress: impl FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<(), InstallError> {
        let files = list_game(&disc.join(GAME))
            .map_err(|(path, source)| InstallError::Read { path, source })?;
        let total: u64 = files.iter().map(|f| f.size).sum();
        fs::create_dir_all(&self.root).map_err(write_err(&self.root))?;
        let need = total.saturating_add(KEEP_FREE);
        if free_bytes(&self.root).is_some_and(|free| free < need) {
            return Err(InstallError::NoRoom { need });
        }
        let partial = self.partial(id);
        remove_tree(&partial).map_err(write_err(&partial))?;
        let game = partial.join(GAME);
        let result = copy_files(&disc.join(GAME), &game, &files, total, progress, cancel)
            .and_then(|()| self.complete(id, title, fingerprint, total));
        if result.is_err() {
            let _ = fs::remove_dir_all(&partial);
        }
        result
    }

    /// Every file is in `<id>.partial`: it is marked complete and takes the place of an earlier
    /// install.
    fn complete(
        &self,
        id: &str,
        title: &str,
        fingerprint: &str,
        bytes: u64,
    ) -> Result<(), InstallError> {
        let partial = self.partial(id);
        let mark = Mark {
            title: title.into(),
            fingerprint: fingerprint.into(),
            bytes,
        };
        let mark_path = partial.join(MARK);
        fs::write(&mark_path, toml::to_string(&mark).expect("mark serializes"))
            .map_err(write_err(&mark_path))?;
        File::open(&partial).and_then(|d| d.sync_all()).ok();
        let dest = self.root.join(id);
        let _ = fs::remove_dir_all(&dest);
        fs::rename(&partial, &dest).map_err(write_err(&dest))
    }
}

/// What turns a failed write to `path` into an [`InstallError`].
fn write_err(path: &Path) -> impl Fn(io::Error) -> InstallError + use<> {
    let path = path.display().to_string();
    move |source| InstallError::Write {
        path: path.clone(),
        source,
    }
}

/// Removes a folder and everything in it; that it isn't there is fine.
fn remove_tree(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Copies `files` (listed from `from`) to the folder `to`.
fn copy_files(
    from: &Path,
    to: &Path,
    files: &[Entry],
    total: u64,
    mut progress: impl FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<(), InstallError> {
    fs::create_dir_all(to).map_err(write_err(to))?;
    let mut done = 0;
    progress(Progress { done, total });
    for f in files {
        let dst = to.join(&f.path);
        if f.dir {
            fs::create_dir_all(&dst).map_err(write_err(&dst))?;
            continue;
        }
        let src = from.join(&f.path);
        copy_file(&src, &dst, f, &mut done, total, &mut progress, cancel)?;
    }
    Ok(())
}

/// Makes `exec` (relative to `game_dir`) executable: discs carry no permission bits.
pub fn make_executable(game_dir: &Path, exec: &str) -> io::Result<()> {
    let p = game_dir.join(exec);
    let mut perm = fs::metadata(&p)?.permissions();
    // A handheld's game lies on a read-only filesystem: nothing to change, nothing to fail.
    if perm.mode() & 0o111 == 0o111 {
        return Ok(());
    }
    perm.set_mode(perm.mode() | 0o111);
    fs::set_permissions(&p, perm)
}

struct Entry {
    path: String,
    size: u64,
    dir: bool,
}

/// Every folder and regular file under `game` (symlinks are not followed or copied), by path.
fn list_game(game: &Path) -> Result<Vec<Entry>, (String, io::Error)> {
    fn walk(base: &Path, rel: &Path, out: &mut Vec<Entry>) -> Result<(), (String, io::Error)> {
        let dir = base.join(rel);
        let entries = fs::read_dir(&dir).map_err(|e| (dir.display().to_string(), e))?;
        let mut names: Vec<_> = entries.flatten().collect();
        names.sort_by_key(|e| e.file_name());
        for e in names {
            let path = rel.join(e.file_name());
            let ft = e
                .file_type()
                .map_err(|err| (path.display().to_string(), err))?;
            let name = path.to_string_lossy().into_owned();
            if ft.is_dir() {
                out.push(Entry {
                    path: name,
                    size: 0,
                    dir: true,
                });
                walk(base, &path, out)?;
            } else if ft.is_file() {
                let size = e.metadata().map_err(|err| (name.clone(), err))?.len();
                out.push(Entry {
                    path: name,
                    size,
                    dir: false,
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(game, Path::new(""), &mut out)?;
    Ok(out)
}

/// The fingerprint of a disc: a hash of the manifest's bytes and every `game/` path and size.
/// Cheap (no file is read), and any change to the manifest or the files' set or sizes changes it.
pub fn fingerprint(disc: &Path) -> io::Result<String> {
    let mut h = blake3::Hasher::new();
    let manifest = fs::read(disc.join(novadisc_media::manifest::GAME_MANIFEST))?;
    h.update(&(manifest.len() as u64).to_le_bytes());
    h.update(&manifest);
    hash_files(&mut h, &list_game(&disc.join(GAME)).map_err(|(_, e)| e)?);
    Ok(h.finalize().to_hex().to_string())
}

fn hash_files(h: &mut blake3::Hasher, files: &[Entry]) {
    for f in files {
        h.update(f.path.as_bytes());
        h.update(&[0, f.dir as u8]);
        h.update(&f.size.to_le_bytes());
    }
}

/// Discs carry no permission bits: what starts like a program gets them back.
fn is_program(head: &[u8]) -> bool {
    head.starts_with(b"\x7fELF") || head.starts_with(b"#!")
}

fn copy_file(
    from: &Path,
    to: &Path,
    f: &Entry,
    done: &mut u64,
    total: u64,
    progress: &mut impl FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<(), InstallError> {
    let read = |source| InstallError::Read {
        path: f.path.clone(),
        source,
    };
    let write = |source| InstallError::Write {
        path: to.display().to_string(),
        source,
    };
    let mbps: Option<f64> = std::env::var(TEST_DISC_MBPS)
        .ok()
        .and_then(|v| v.parse().ok());
    let mut src = File::open(from).map_err(read)?;
    let mut dst = File::create(to).map_err(write)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut copied = 0;
    let mut program = false;
    while copied < f.size {
        if cancel.load(Ordering::Relaxed) {
            return Err(InstallError::Cancelled);
        }
        let n = src.read(&mut buf).map_err(read)?;
        if n == 0 {
            // The file is shorter than the directory said: a read problem.
            return Err(read(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "shorter than listed",
            )));
        }
        if copied == 0 {
            program = is_program(&buf[..n]);
        }
        dst.write_all(&buf[..n]).map_err(write)?;
        copied += n as u64;
        *done += n as u64;
        if let Some(mbps) = mbps {
            std::thread::sleep(std::time::Duration::from_secs_f64(n as f64 / (mbps * 1e6)));
        }
        progress(Progress { done: *done, total });
    }
    dst.sync_all().map_err(write)?;
    let mut perm = fs::metadata(to).map_err(write)?.permissions();
    perm.set_mode(if program { 0o755 } else { 0o644 });
    fs::set_permissions(to, perm).map_err(write)
}

/// Free bytes of the filesystem holding `path`.
pub fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0)
        .then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc(root: &Path, game_file: &str) {
        fs::create_dir_all(root.join("game/sub")).unwrap();
        fs::write(root.join("novadisc.toml"), "novadisc = 1\n").unwrap();
        fs::write(root.join("game/run.sh"), "#!/bin/sh\n").unwrap();
        fs::write(root.join("game/sub/data.bin"), game_file).unwrap();
    }

    #[test]
    fn installs_lists_and_deletes_and_knows_its_disc_again() {
        let t = tempfile::tempdir().unwrap();
        let (d, data) = (t.path().join("disc"), t.path().join("data"));
        disc(&d, "12345");
        let installs = Installs::new(&data);
        let fp = fingerprint(&d).unwrap();
        assert!(!installs.is_current("id1", &fp));
        let mut last = None;
        installs
            .install(
                "id1",
                "A Game",
                &d,
                &fp,
                |p| last = Some(p),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            last,
            Some(Progress {
                done: 15,
                total: 15
            })
        );
        assert!(installs.is_current("id1", &fp));
        assert_eq!(
            fs::read_to_string(installs.game_dir("id1").join("sub/data.bin")).unwrap(),
            "12345"
        );
        assert_eq!(
            installs.list(),
            vec![Installed {
                id: "id1".into(),
                title: "A Game".into(),
                bytes: 15,
                complete: true,
            }]
        );
        make_executable(&installs.game_dir("id1"), "run.sh").unwrap();
        let mode = fs::metadata(installs.game_dir("id1").join("run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);

        // Another disc of the same game: a new fingerprint, reinstalled over the old one.
        disc(&d, "123456");
        let fp2 = fingerprint(&d).unwrap();
        assert_ne!(fp, fp2);
        assert!(!installs.is_current("id1", &fp2));
        installs
            .install("id1", "A Game", &d, &fp2, |_| {}, &AtomicBool::new(false))
            .unwrap();
        assert!(installs.is_current("id1", &fp2));
        assert_eq!(installs.list()[0].bytes, 16);

        installs.delete("id1").unwrap();
        assert!(installs.list().is_empty() && !installs.is_current("id1", &fp2));
        assert!(installs.delete("../x").is_err());
    }

    #[test]
    fn a_failed_install_leaves_nothing_and_keeps_the_old_one() {
        let t = tempfile::tempdir().unwrap();
        let (d, data) = (t.path().join("disc"), t.path().join("data"));
        disc(&d, "12345");
        let installs = Installs::new(&data);
        let fp = fingerprint(&d).unwrap();
        installs
            .install("id1", "G", &d, &fp, |_| {}, &AtomicBool::new(false))
            .unwrap();
        // The disc is pulled halfway.
        disc(&d, "abcdef");
        let cancel = AtomicBool::new(false);
        let err = installs
            .install(
                "id1",
                "G",
                &d,
                "other",
                |p| cancel.store(p.done >= 10, Ordering::Relaxed),
                &cancel,
            )
            .unwrap_err();
        assert!(matches!(err, InstallError::Cancelled), "{err}");
        assert!(installs.is_current("id1", &fp), "the old install stays");
        assert!(!data.join("installs/id1.partial").exists());
        // A read error (a file that is listed but unreadable).
        fs::set_permissions(
            d.join("game/sub/data.bin"),
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        if unsafe { libc::geteuid() } != 0 {
            let err = installs
                .install("id2", "G2", &d, "x", |_| {}, &AtomicBool::new(false))
                .unwrap_err();
            assert!(matches!(err, InstallError::Read { .. }), "{err}");
            assert!(installs.list().iter().all(|i| i.id != "id2"));
            assert!(!data.join("installs/id2.partial").exists());
        }
        fs::set_permissions(
            d.join("game/sub/data.bin"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        fs::create_dir_all(data.join("installs/zz.partial/game")).unwrap();
        installs.sweep_partials();
        assert!(!data.join("installs/zz.partial").exists());
    }
}
