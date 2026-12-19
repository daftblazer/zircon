//! Installing a game that is laid out in parts ("Parts" in `docs/disc-format.md`): folders and
//! SquashFS files, on one disc or over a set of discs, laid over each other in one game folder.
//!
//! Each part is first made whole in a folder of its own (`<id>.partial/part`), checked, and only
//! then moved into the game. A set that still needs a disc keeps the parts it has, with
//! `set.toml` saying which, so it goes on from there after a disc change, a pulled disc or a
//! restart. Every step is on the drive before `set.toml` names it.

use std::collections::BTreeSet;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use novadisc_media::manifest::{ART_BACKDROP, ART_LABEL, ART_TITLE, GAME_MANIFEST, Part};
use novadisc_media::{GameManifest, Platform};

use super::*;

const STATE: &str = "set.toml";
/// Where a part is made whole before it joins the game.
const STAGE: &str = "part";
const LOG: &str = "unpack.log";

/// How often a running unpack is looked at (progress, cancel).
const UNPACK_POLL: Duration = Duration::from_millis(100);
/// What an unpack may write beyond the size the manifest gives before it is stopped: it must not
/// fill the console's storage, whose room was checked with that size.
const UNPACK_SLACK: u64 = 16 << 20;

/// `<id>.partial/set.toml`: how far an install in parts is.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct State {
    pub title: String,
    fingerprint: String,
    /// The bytes of the parts that are in.
    pub bytes: u64,
    /// The parts that are in, by path.
    done: BTreeSet<String>,
    /// The part being moved from the stage into the game: the move is finished when the install
    /// goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    joining: Option<String>,
}

/// A game in parts, as one of its discs shows it.
pub struct InParts<'a> {
    pub id: &'a str,
    pub manifest: &'a GameManifest,
    /// The platform of the launch entry that will run.
    pub platform: Platform,
    /// That entry's program.
    pub exec: &'a str,
    /// The disc that is in.
    pub disc: &'a Path,
    /// [`parts_fingerprint`] of that disc.
    pub fingerprint: &'a str,
}

impl InParts<'_> {
    fn needed(&self) -> impl Iterator<Item = &Part> {
        let platform = self.platform;
        self.manifest
            .part
            .iter()
            .filter(move |p| p.is_for(platform))
    }

    fn missing(&self, state: &State) -> impl Iterator<Item = &Part> {
        self.needed().filter(|p| !state.done.contains(&p.path))
    }
}

/// The fingerprint of a game in parts: the same for every disc of its set (a hash of the manifest
/// without `disc`) and different for each platform, whose parts differ. A game on one disc also
/// counts the files of its parts, like [`fingerprint`].
pub fn parts_fingerprint(
    disc: &Path,
    manifest: &GameManifest,
    platform: Platform,
) -> io::Result<String> {
    let invalid = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    let mut table: toml::Table = fs::read_to_string(disc.join(GAME_MANIFEST))?
        .parse()
        .map_err(|e: toml::de::Error| invalid(e.to_string()))?;
    table.remove("disc");
    let text = toml::to_string(&table).map_err(|e| invalid(e.to_string()))?;
    let mut h = blake3::Hasher::new();
    h.update(b"parts\0");
    h.update(platform.as_str().as_bytes());
    h.update(&(text.len() as u64).to_le_bytes());
    h.update(text.as_bytes());
    if manifest.disc.is_none_or(|d| d[1] <= 1) {
        for p in &manifest.part {
            let at = disc.join(&p.path);
            h.update(p.path.as_bytes());
            if p.is_packed() {
                h.update(&fs::metadata(&at)?.len().to_le_bytes());
            } else {
                hash_files(&mut h, &list_game(&at).map_err(|(_, e)| e)?);
            }
        }
    }
    Ok(h.finalize().to_hex().to_string())
}

/// One install in parts at a time: a cancelled one may still be cleaning up when its disc is
/// already back in.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static BUSY: Mutex<()> = Mutex::new(());
    BUSY.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Installs {
    /// The folder of an unfinished set. It holds the disc's pictures under their disc paths
    /// (`art/title.png`...), for the screen that asks for the next disc.
    pub fn unfinished_dir(&self, id: &str) -> PathBuf {
        self.partial(id)
    }

    pub(crate) fn state(&self, id: &str) -> Option<State> {
        toml::from_str(&fs::read_to_string(self.partial(id).join(STATE)).ok()?).ok()
    }

    /// The disc an unfinished install of this very set still needs: the lowest of them. `None`:
    /// nothing of it is in.
    pub fn wants_disc(&self, g: &InParts) -> Option<u32> {
        let state = self.state(g.id)?;
        if state.fingerprint != g.fingerprint || state.done.is_empty() {
            return None;
        }
        g.missing(&state).map(disc_of).min()
    }

    /// Installs the parts on the disc that is in, going on from the discs before it. `Ok(None)`:
    /// the game is complete. `Ok(Some(n))`: disc `n` is needed next (the lowest one missing; any
    /// other missing one does too).
    ///
    /// Blocking, with `progress` (over the whole set) and `cancel` as in [`Installs::install`].
    /// A failure keeps the parts that were in and nothing of the one it was at; a build that can
    /// never work ([`InstallError::Broken`]) leaves nothing.
    pub fn install_parts(
        &self,
        g: &InParts,
        mut progress: impl FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Option<u32>, InstallError> {
        let _one = one_at_a_time();
        let partial = self.partial(g.id);
        fs::create_dir_all(&self.root).map_err(write_err(&self.root))?;
        let mut state = match self.state(g.id) {
            Some(s) if s.fingerprint == g.fingerprint => s,
            // Another build's, or a copy that was cut short.
            _ => {
                remove_tree(&partial).map_err(write_err(&partial))?;
                State {
                    title: g.manifest.title.clone(),
                    fingerprint: g.fingerprint.into(),
                    ..State::default()
                }
            }
        };
        let result = self.add_parts(g, &partial, &mut state, &mut progress, cancel);
        match &result {
            Ok(_) => {}
            Err(InstallError::Broken { .. }) => drop(remove_tree(&partial)),
            // An unfinished join is kept: it needs no disc.
            Err(_) if state.done.is_empty() && state.joining.is_none() => {
                drop(remove_tree(&partial))
            }
            Err(_) if state.joining.is_none() => drop(remove_tree(&partial.join(STAGE))),
            Err(_) => {}
        }
        result
    }

    fn add_parts(
        &self,
        g: &InParts,
        partial: &Path,
        state: &mut State,
        progress: &mut impl FnMut(Progress),
        cancel: &AtomicBool,
    ) -> Result<Option<u32>, InstallError> {
        let game = partial.join(GAME);
        let stage = partial.join(STAGE);
        fs::create_dir_all(&game).map_err(write_err(&game))?;
        if let Some(path) = state.joining.clone() {
            self.join(g, partial, state, &path)?;
        }
        let total: u64 = g.needed().map(|p| p.size).sum();
        let missing: u64 = g.missing(state).map(|p| p.size).sum();
        let need = missing.saturating_add(KEEP_FREE);
        if free_bytes(partial).is_some_and(|free| free < need) {
            return Err(InstallError::NoRoom { need });
        }
        progress(Progress {
            done: state.bytes,
            total,
        });
        let here = g.manifest.disc_number();
        let now: Vec<&Part> = g.missing(state).filter(|p| disc_of(p) == here).collect();
        if g.missing(state).count() > now.len() {
            keep_art(g.disc, partial);
        }
        for p in now {
            remove_tree(&stage).map_err(write_err(&stage))?;
            let from = g.disc.join(&p.path);
            let before = state.bytes;
            let mut at = |n: u64| {
                progress(Progress {
                    done: before + n.min(p.size),
                    total,
                })
            };
            if p.is_packed() {
                unpack(p, &from, &stage, &partial.join(LOG), &mut at, cancel)?;
            } else {
                copy_part(p, &from, &stage, &mut at, cancel)?;
            }
            state.joining = Some(p.path.clone());
            write_state(partial, state)?;
            self.join(g, partial, state, &p.path)?;
            progress(Progress {
                done: state.bytes,
                total,
            });
        }
        if let Some(next) = g.missing(state).map(disc_of).min() {
            return Ok(Some(next));
        }
        if !game.join(g.exec).is_file() {
            return Err(broken(format!("{} is in none of its parts", g.exec)));
        }
        for extra in ["art", STAGE] {
            remove_tree(&partial.join(extra)).map_err(write_err(partial))?;
        }
        self.complete(g.id, &g.manifest.title, g.fingerprint, total)?;
        // Last: a power cut before this would have left the set to go on from.
        for extra in [STATE, LOG] {
            let _ = fs::remove_file(self.root.join(g.id).join(extra));
        }
        Ok(None)
    }

    /// Moves the stage into the game and notes the part as in.
    fn join(
        &self,
        g: &InParts,
        partial: &Path,
        state: &mut State,
        path: &str,
    ) -> Result<(), InstallError> {
        let stage = partial.join(STAGE);
        if stage.exists() {
            merge(&stage, &partial.join(GAME))?;
        }
        state.joining = None;
        if state.done.insert(path.to_string()) {
            let part = g.manifest.part.iter().find(|p| p.path == path);
            state.bytes += part.map_or(0, |p| p.size);
        }
        write_state(partial, state)
    }
}

/// The disc of its set that holds a part.
fn disc_of(p: &Part) -> u32 {
    p.disc.unwrap_or(1)
}

fn broken(what: String) -> InstallError {
    InstallError::Broken { what }
}

/// Writes `set.toml` so that a power cut leaves the old one or the new one, with everything
/// written before it on the drive.
fn write_state(partial: &Path, state: &State) -> Result<(), InstallError> {
    let (to, new) = (partial.join(STATE), partial.join("set.new"));
    (|| {
        sync_tree(partial)?;
        fs::write(&new, toml::to_string(state).expect("state serializes"))?;
        File::open(&new)?.sync_all()?;
        fs::rename(&new, &to)?;
        File::open(partial)?.sync_all()
    })()
    .map_err(write_err(&to))
}

/// Puts everything written to the filesystem of `dir` on its drive.
fn sync_tree(dir: &Path) -> io::Result<()> {
    let d = File::open(dir)?;
    match unsafe { libc::syncfs(d.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// The disc's pictures, kept for the screen that asks for the next disc: by then this one is out.
fn keep_art(disc: &Path, partial: &Path) {
    let _ = fs::create_dir_all(partial.join("art"));
    for name in [ART_TITLE, ART_BACKDROP, ART_LABEL] {
        let (from, to) = (disc.join(name), partial.join(name));
        if !to.exists() && fs::symlink_metadata(&from).is_ok_and(|m| m.is_file()) {
            let _ = fs::copy(from, to);
        }
    }
}

/// Copies a plain part to the stage.
fn copy_part(
    p: &Part,
    from: &Path,
    stage: &Path,
    at: &mut impl FnMut(u64),
    cancel: &AtomicBool,
) -> Result<(), InstallError> {
    let files = list_game(from).map_err(|(path, source)| InstallError::Read { path, source })?;
    let size: u64 = files.iter().map(|f| f.size).sum();
    if size > p.size {
        return Err(too_big(p));
    }
    copy_files(from, stage, &files, size, |now| at(now.done), cancel)
}

fn too_big(p: &Part) -> InstallError {
    broken(format!(
        "part \"{}\" holds more than its {} bytes",
        p.path, p.size
    ))
}

/// Unpacks a packed part to the stage, with `unsquashfs`.
fn unpack(
    p: &Part,
    from: &Path,
    stage: &Path,
    log: &Path,
    at: &mut impl FnMut(u64),
    cancel: &AtomicBool,
) -> Result<(), InstallError> {
    let messages = File::create(log).map_err(write_err(log))?;
    let mut cmd = Command::new("unsquashfs");
    cmd.args(["-no-progress", "-quiet", "-no-xattrs", "-d"])
        .args([stage, from])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(messages);
    // It ends with the console, whatever ends that.
    unsafe {
        cmd.pre_exec(
            || match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            },
        );
    }
    let mut child = cmd.spawn().map_err(|e| InstallError::Unpack {
        path: p.path.clone(),
        why: format!("unsquashfs doesn't start: {e}"),
    })?;
    let status = loop {
        let ended = child.try_wait().map_err(|source| InstallError::Read {
            path: p.path.clone(),
            source,
        })?;
        if let Some(status) = ended {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child);
            return Err(InstallError::Cancelled);
        }
        if let Some(n) = written(&child) {
            if n > p.size.saturating_add(UNPACK_SLACK) {
                stop(&mut child);
                return Err(too_big(p));
            }
            at(n);
        }
        std::thread::sleep(UNPACK_POLL);
    };
    if !status.success() {
        let said = fs::read_to_string(log).unwrap_or_default();
        let why = said
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("no reason given");
        if said.contains("No space left on device") {
            return Err(write_err(stage)(io::Error::from_raw_os_error(libc::ENOSPC)));
        }
        return Err(InstallError::Unpack {
            path: p.path.clone(),
            why: format!("{status}: {why}"),
        });
    }
    if check_tree(stage)? > p.size {
        return Err(too_big(p));
    }
    Ok(())
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The bytes a running program has written.
fn written(child: &Child) -> Option<u64> {
    let io = fs::read_to_string(format!("/proc/{}/io", child.id())).ok()?;
    io.lines()
        .find_map(|l| l.strip_prefix("wchar: "))?
        .trim()
        .parse()
        .ok()
}

/// Makes an unpacked tree what a copied one is: only folders and regular files, with the
/// permissions an install gives them. Returns the bytes of its files.
fn check_tree(dir: &Path) -> Result<u64, InstallError> {
    let mode = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m));
    let mut size = 0;
    // First of all the folder itself: the image may have left it closed.
    mode(dir, 0o755).map_err(write_err(dir))?;
    for e in fs::read_dir(dir).map_err(write_err(dir))? {
        let e = e.map_err(write_err(dir))?;
        let path = e.path();
        let kind = e.file_type().map_err(write_err(&path))?;
        if kind.is_dir() {
            size += check_tree(&path)?;
        } else if kind.is_file() {
            mode(&path, 0o644).map_err(write_err(&path))?;
            let mut head = Vec::new();
            let f = File::open(&path).map_err(write_err(&path))?;
            size += f.metadata().map_err(write_err(&path))?.len();
            f.take(4).read_to_end(&mut head).map_err(write_err(&path))?;
            if is_program(&head) {
                mode(&path, 0o755).map_err(write_err(&path))?;
            }
        } else {
            return Err(broken(format!(
                "\"{}\" is neither a file nor a folder",
                e.file_name().to_string_lossy()
            )));
        }
    }
    Ok(size)
}

/// Moves everything in `from` into `to`, folders into folders; `from` is gone afterwards. No file
/// may be there already.
fn merge(from: &Path, to: &Path) -> Result<(), InstallError> {
    for e in fs::read_dir(from).map_err(write_err(from))? {
        let e = e.map_err(write_err(from))?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        match fs::symlink_metadata(&dst) {
            Err(_) => fs::rename(&src, &dst).map_err(write_err(&dst))?,
            Ok(m) if m.is_dir() && e.file_type().is_ok_and(|t| t.is_dir()) => merge(&src, &dst)?,
            Ok(_) => {
                return Err(broken(format!(
                    "\"{}\" is in two of its parts",
                    e.file_name().to_string_lossy()
                )));
            }
        }
    }
    fs::remove_dir(from).map_err(write_err(from))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"novadisc = 1
id = "steam:1"
title = "Big"
disc = [1, 3]
[[launch]]
platform = "linux-x86_64"
exec = "bin/game"
[[launch]]
platform = "windows-x86_64"
exec = "game.exe"
[[part]]
path = "parts/data"
size = 4
disc = 1
[[part]]
path = "parts/linux.squashfs"
size = 15
disc = 2
platforms = ["linux-x86_64"]
[[part]]
path = "parts/windows"
size = 3
disc = 3
platforms = ["windows-x86_64"]
[[part]]
path = "parts/more"
size = 5
disc = 3
"#;

    fn write(p: PathBuf, b: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    }

    fn pack(from: &Path, to: &Path) {
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        let out = Command::new("mksquashfs")
            .args([from, to])
            .args(["-comp", "zstd", "-b", "1M", "-all-root", "-no-xattrs"])
            .args(["-noappend", "-quiet", "-no-progress"])
            .output()
            .expect("mksquashfs (squashfs-tools) is needed for this test");
        assert!(out.status.success(), "{out:?}");
    }

    struct Set {
        dir: tempfile::TempDir,
        installs: Installs,
    }

    impl Set {
        /// The three discs of [`MANIFEST`].
        fn new() -> Set {
            let dir = tempfile::tempdir().unwrap();
            let t = dir.path();
            for n in 1..=3 {
                let text = MANIFEST.replace("[1, 3]", &format!("[{n}, 3]"));
                write(t.join(format!("d{n}/novadisc.toml")), text.as_bytes());
            }
            write(t.join("d1/parts/data/data/big.pak"), b"data");
            write(t.join("d1/art/title.png"), b"png");
            write(t.join("src/bin/game"), b"#!/bin/sh\nhi\n\n\n");
            let closed = fs::Permissions::from_mode(0o555);
            fs::set_permissions(t.join("src/bin"), closed).unwrap();
            pack(&t.join("src"), &t.join("d2/parts/linux.squashfs"));
            write(t.join("d3/parts/windows/game.exe"), b"MZ!");
            write(t.join("d3/parts/more/data/more.pak"), b"more!");
            let installs = Installs::new(&t.join("data"));
            Set { dir, installs }
        }

        fn disc(&self, n: u32) -> PathBuf {
            self.dir.path().join(format!("d{n}"))
        }

        fn with<T>(&self, n: u32, f: impl FnOnce(&InParts) -> T) -> T {
            let disc = self.disc(n);
            let text = fs::read_to_string(disc.join(GAME_MANIFEST)).unwrap();
            let manifest = GameManifest::parse(&text).unwrap();
            let platform = Platform::LinuxX86_64;
            f(&InParts {
                id: "steam-1",
                manifest: &manifest,
                platform,
                exec: "bin/game",
                disc: &disc,
                fingerprint: &parts_fingerprint(&disc, &manifest, platform).unwrap(),
            })
        }

        fn insert(&self, n: u32) -> Result<Option<u32>, InstallError> {
            self.with(n, |g| {
                self.installs
                    .install_parts(g, |_| {}, &AtomicBool::new(false))
            })
        }

        fn current(&self, n: u32) -> bool {
            self.with(n, |g| self.installs.is_current(g.id, g.fingerprint))
        }
    }

    #[test]
    fn a_set_installs_in_any_order_and_any_disc_of_it_is_current() {
        let s = Set::new();
        assert_eq!(s.insert(3).unwrap(), Some(1), "asks for the lowest missing");
        assert_eq!(s.insert(3).unwrap(), Some(1), "the same disc adds nothing");
        assert_eq!(s.insert(1).unwrap(), Some(2));
        // A restart keeps what is in, and Storage shows it.
        s.installs.sweep_partials();
        let listed = s.installs.list();
        assert!(!listed[0].complete && listed[0].bytes == 9, "{listed:?}");
        assert_eq!(s.with(2, |g| s.installs.wants_disc(g)), Some(2));
        let dir = s.installs.unfinished_dir("steam-1");
        assert!(dir.join(ART_TITLE).is_file(), "the title is kept");

        let mut seen = Vec::new();
        s.with(2, |g| {
            let done = AtomicBool::new(false);
            let r = s.installs.install_parts(g, |p| seen.push(p), &done);
            assert_eq!(r.unwrap(), None);
        });
        assert_eq!((seen[0].done, seen[0].total), (9, 24));
        assert_eq!(seen.last().unwrap().done, 24);
        assert!((1..=3).all(|n| s.current(n)), "any disc starts it");
        let game = s.installs.game_dir("steam-1");
        assert_eq!(fs::read(game.join("data/big.pak")).unwrap(), b"data");
        assert_eq!(fs::read(game.join("data/more.pak")).unwrap(), b"more!");
        assert!(!game.join("game.exe").exists(), "no other platform's part");
        let mode = |p| fs::metadata(game.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("bin"), mode("bin/game")), (0o755, 0o755));
        let mut names: Vec<_> = fs::read_dir(game.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["game", "install.toml"], "nothing of the work stays");
        let listed = s.installs.list();
        assert!(listed[0].complete && listed[0].bytes == 24, "{listed:?}");
    }

    #[test]
    fn a_cancel_or_a_bad_disc_keeps_the_parts_that_were_in() {
        let s = Set::new();
        s.with(1, |g| {
            let r = s.installs.install_parts(g, |_| {}, &AtomicBool::new(true));
            assert!(matches!(r, Err(InstallError::Cancelled)));
        });
        assert!(!s.installs.unfinished_dir("steam-1").exists());
        s.insert(1).unwrap();
        s.with(2, |g| {
            let r = s.installs.install_parts(g, |_| {}, &AtomicBool::new(true));
            // So small a part may be unpacked before the first look.
            assert!(
                matches!(r, Err(InstallError::Cancelled) | Ok(Some(3))),
                "{r:?}"
            );
        });
        // A disc that can't be read.
        let s = Set::new();
        s.insert(1).unwrap();
        let packed = s.disc(2).join("parts/linux.squashfs");
        let good = fs::read(&packed).unwrap();
        fs::write(&packed, &good[..100]).unwrap();
        let err = s.insert(2).unwrap_err();
        assert!(matches!(err, InstallError::Unpack { .. }), "{err}");
        assert!(!s.installs.unfinished_dir("steam-1").join(STAGE).exists());
        fs::write(&packed, good).unwrap();
        assert_eq!(s.insert(2).unwrap(), Some(3));
        assert_eq!(s.insert(3).unwrap(), None);
    }

    #[test]
    fn a_join_cut_short_is_finished() {
        let s = Set::new();
        s.insert(1).unwrap();
        let dir = s.installs.unfinished_dir("steam-1");
        // Half of disc 3's part moved, then the power went.
        let mut state = s.installs.state("steam-1").unwrap();
        state.joining = Some("parts/more".into());
        write_state(&dir, &state).unwrap();
        write(dir.join("part/data/more.pak"), b"more!");
        s.installs.sweep_partials();
        assert_eq!(s.insert(2).unwrap(), None, "disc 3 isn't asked for again");
        assert!(
            s.installs
                .game_dir("steam-1")
                .join("data/more.pak")
                .exists()
        );
    }

    #[test]
    fn another_build_starts_over_and_the_old_install_stays_until_it_is_done() {
        let s = Set::new();
        for n in 1..=3 {
            s.insert(n).unwrap();
        }
        assert!(s.current(1));
        for n in 1..=3 {
            let m = s.disc(n).join(GAME_MANIFEST);
            let text = fs::read_to_string(&m).unwrap();
            fs::write(&m, format!("version = \"2\"\n{text}")).unwrap();
        }
        assert!(!s.current(1));
        s.insert(1).unwrap();
        assert!(s.installs.game_dir("steam-1").join("bin/game").exists());
        let listed = s.installs.list();
        assert_eq!((listed.len(), listed[0].bytes), (1, 28), "{listed:?}");
        s.insert(2).unwrap();
        s.insert(3).unwrap();
        assert!(s.current(2));
        s.installs.delete("steam-1").unwrap();
        assert!(s.installs.list().is_empty());
    }

    #[test]
    fn builds_that_can_never_work_leave_nothing() {
        // A file in two parts.
        let s = Set::new();
        write(s.disc(3).join("parts/more/data/big.pak"), b"");
        s.insert(1).unwrap();
        let err = s.insert(3).unwrap_err();
        assert!(err.to_string().contains("two of its parts"), "{err}");
        assert!(!s.installs.unfinished_dir("steam-1").exists());
        // More than the manifest says.
        write(s.disc(1).join("parts/data/more"), b"x");
        assert!(matches!(s.insert(1), Err(InstallError::Broken { .. })));
        // A link out of the game, and a missing program.
        for link in [true, false] {
            let s = Set::new();
            let src = s.dir.path().join("src2");
            fs::create_dir_all(&src).unwrap();
            if link {
                std::os::unix::fs::symlink("/etc", src.join("bin")).unwrap();
            }
            pack(&src, &s.disc(2).join("parts/linux.squashfs"));
            s.insert(1).unwrap();
            s.insert(3).unwrap();
            let err = s.insert(2).unwrap_err();
            assert!(matches!(err, InstallError::Broken { .. }), "{err}");
        }
    }
}
