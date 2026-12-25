//! Saves (see "Memory cards" in `docs/disc-format.md`).
//!
//! A game writes to a staging folder on the console. [`sync`] writes staging to a save location
//! (`<root>/saves/<cart-id>/save/`) so that a card pulled at any moment holds either the
//! previous save or the new one, and keeps the previous save in `history/`; [`repair`] finishes
//! or discards an interrupted write.
//!
//! On btrfs (every memory card) `save/` is a subvolume and the previous version is a read-only
//! snapshot, so history costs only the files that changed. Where the location is not btrfs (the
//! console's internal memory, on the root filesystem) the same folders are plain directories
//! and a version is a full copy (a reflink copy where the filesystem has them).

mod btrfs;

use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zircon_media::CardManifest;

pub use zircon_media::is_btrfs;

/// The current save of a game.
const SLOT: &str = "save";
/// A complete new save, not yet swapped in.
const SLOT_NEW: &str = "save.new";
/// A new save being written.
const SLOT_TMP: &str = "save.tmp";
/// Earlier versions of `save/`, one folder per version named by its time.
const HISTORY: &str = "history";

/// How many history entries Zircon keeps per game and location; older ones are deleted after
/// a successful save. Entries are kept per play session (see [`trim_history`]), so this is also
/// the number of sessions that are remembered. The newest entry is never deleted.
pub const HISTORY_KEEP: usize = 10;

/// Zircon-only bookkeeping inside `history/` (not part of the standard: a player ignores
/// names that aren't history entries): which play session wrote the save that pushed each entry
/// into history, as `entry name = session id`.
const SESSIONS_FILE: &str = ".zircon-sessions.toml";

/// Where a game's saves live for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveLocation {
    pub kind: LocationKind,
    /// The card's filesystem root.
    pub root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationKind {
    /// A memory card (a btrfs drive with `card.toml`).
    Card {
        id: String,
        name: String,
    },
    /// A folder standing in for a card in development and tests: any filesystem.
    DevFolder {
        id: String,
        name: String,
    },
    Internal,
}

impl SaveLocation {
    /// `<root>/saves/<cart-id>/`.
    pub fn game_dir(&self, cart_id: &str) -> PathBuf {
        self.root.join("saves").join(cart_id)
    }

    /// The tag stored in staging state: `card:<id>` or `internal`.
    pub fn tag(&self) -> String {
        match &self.kind {
            LocationKind::Card { id, .. } | LocationKind::DevFolder { id, .. } => {
                format!("card:{id}")
            }
            LocationKind::Internal => "internal".into(),
        }
    }

    /// The place's name alone, as a label: the card's name, or "Internal memory".
    pub fn name(&self) -> String {
        match &self.kind {
            LocationKind::Card { name, .. } | LocationKind::DevFolder { name, .. } => name.clone(),
            LocationKind::Internal => "Internal memory".into(),
        }
    }

    pub fn describe(&self) -> String {
        match &self.kind {
            LocationKind::Card { name, .. } | LocationKind::DevFolder { name, .. } => {
                format!("memory card \"{name}\"")
            }
            LocationKind::Internal => "internal memory".into(),
        }
    }

    /// Refuses a memory card that is not btrfs: saves are never written to one. (Internal
    /// memory may be any filesystem; it falls back to plain folders.)
    pub fn check_writable(&self) -> io::Result<()> {
        match self.kind {
            LocationKind::Card { .. } if !is_btrfs(&self.root) => Err(io::Error::other(
                "this memory card is not btrfs and needs formatting",
            )),
            _ => Ok(()),
        }
    }
}

fn fsync_dir(dir: &Path) {
    // Best effort: some filesystems refuse fsync on directories; syncfs covers them.
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Flushes the whole filesystem that holds `path`.
pub fn syncfs(path: &Path) -> io::Result<()> {
    let f = File::open(path)?;
    if unsafe { libc::syncfs(f.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Everything on a card is readable and writable by everyone (the card moves between systems
/// whose user ids differ). Best effort: a folder owned by someone else can't be changed.
fn open_up(path: &Path, dir: bool) {
    let mode = if dir { 0o777 } else { 0o666 };
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

fn make_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    open_up(path, true);
    Ok(())
}

/// `create_dir_all` that opens up the folders it made.
fn make_dirs(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        make_dirs(parent)?;
    }
    match make_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        r => r,
    }
}

/// `FICLONE`: `_IOW(0x94, 9, int)`.
const IOC_FICLONE: libc::c_ulong = 0x4004_9409;

/// Copies one file's contents into `to` (created or replaced), sharing extents when the
/// filesystem can, and fsyncs it.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut src = File::open(from)?;
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(to)?;
    let cloned = unsafe { libc::ioctl(out.as_raw_fd(), IOC_FICLONE as _, src.as_raw_fd()) } == 0;
    if !cloned {
        out.set_len(0)?;
        io::copy(&mut src, &mut out)?;
    }
    open_up(to, false);
    out.sync_all()
}

/// Whether two files hold the same bytes (the sizes are known equal).
fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    use io::Read;
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

fn skipped(name: &std::ffi::OsStr) -> bool {
    // A game's half-written saves.
    name.as_bytes().ends_with(b".tmp")
}

/// Makes the existing folder `dst` hold exactly the regular files and folders of `src`:
/// files that are already equal are left alone (so on btrfs their extents stay shared with the
/// snapshot `dst` came from), the rest are copied, extra entries are removed. Files are
/// fsynced. Symlinks and `*.tmp` files are skipped.
fn sync_tree(src: &Path, dst: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dst)? {
        let entry = entry?;
        let name = entry.file_name();
        let keep = !skipped(&name)
            && fs::symlink_metadata(src.join(&name)).is_ok_and(|m| {
                let ft = entry.file_type().ok();
                ft.is_some_and(|ft| (ft.is_dir() && m.is_dir()) || (ft.is_file() && m.is_file()))
            });
        if !keep {
            remove_all(&entry.path())?;
        }
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if skipped(&name) {
            continue;
        }
        let ft = entry.file_type()?;
        let to = dst.join(&name);
        if ft.is_dir() {
            if !to.is_dir() {
                make_dir(&to)?;
            }
            sync_tree(&entry.path(), &to)?;
        } else if ft.is_file() {
            let (m, old) = (entry.metadata()?, fs::metadata(&to));
            let equal = old.is_ok_and(|o| {
                o.len() == m.len()
                    && (o.modified().ok() == m.modified().ok()
                        || same_content(&entry.path(), &to).unwrap_or(false))
            });
            if !equal {
                copy_file(&entry.path(), &to)?;
                if let Ok(t) = m.modified() {
                    let _ = File::options()
                        .write(true)
                        .open(&to)
                        .map(|f| f.set_modified(t));
                }
            }
        }
    }
    fsync_dir(dst);
    Ok(())
}

/// Copies regular files and folders from `src` into the existing folder `dst`.
fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    sync_tree(src, dst)
}

/// Deletes a file or folder tree, including btrfs subvolumes and read-only ones (the
/// unprivileged way: clear the flag, empty it, `rmdir`). Missing is fine.
fn remove_all(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    if !meta.is_dir() {
        return fs::remove_file(path);
    }
    if btrfs::is_subvolume(path) {
        btrfs::set_readonly(path, false)?;
    }
    for entry in fs::read_dir(path)? {
        remove_all(&entry?.path())?;
    }
    fs::remove_dir(path)
}

/// Makes `dst` a new writable copy of the save folder `src`: a snapshot when both are on
/// btrfs, else a full copy.
fn clone_tree(src: &Path, dst: &Path, on_btrfs: bool) -> io::Result<()> {
    if on_btrfs && btrfs::is_subvolume(src) {
        btrfs::snapshot(src, dst)?;
        open_up(dst, true);
        return Ok(());
    }
    new_empty(dst, on_btrfs)?;
    copy_tree(src, dst)
}

fn new_empty(dst: &Path, on_btrfs: bool) -> io::Result<()> {
    if on_btrfs {
        btrfs::create_subvolume(dst)?;
        open_up(dst, true);
        Ok(())
    } else {
        make_dir(dst)
    }
}

/// What [`repair`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repair {
    Nothing,
    DiscardedIncomplete,
    FinishedSwap,
    /// A history entry was still writable: made read-only.
    MadeReadOnly,
}

/// Finishes or discards an interrupted write in a game's save folder (the table in the
/// format doc).
pub fn repair(game_dir: &Path) -> io::Result<Repair> {
    let mut did = Repair::Nothing;
    if fs::symlink_metadata(game_dir.join(SLOT_TMP)).is_ok() {
        remove_all(&game_dir.join(SLOT_TMP))?;
        did = Repair::DiscardedIncomplete;
    }
    if game_dir.join(SLOT_NEW).is_dir() {
        finish_swap(game_dir, None)?;
        did = Repair::FinishedSwap;
    }
    if lock_history(game_dir) > 0 && did == Repair::Nothing {
        did = Repair::MadeReadOnly;
    }
    if did != Repair::Nothing {
        fsync_dir(game_dir);
    }
    Ok(did)
}

/// Makes every writable subvolume in `history/` read-only; returns how many it changed. A
/// folder owned by someone else can't be changed: it stays as it is.
fn lock_history(game_dir: &Path) -> usize {
    history_names(game_dir)
        .iter()
        .map(|n| game_dir.join(HISTORY).join(n))
        .filter(|p| btrfs::is_subvolume(p) && btrfs::is_readonly(p).ok() == Some(false))
        .filter(|p| btrfs::set_readonly(p, true).is_ok())
        .count()
}

/// `save.new` is complete: the old `save` (if any) goes to `history/`, `save.new` becomes
/// `save`.
fn finish_swap(game_dir: &Path, session: Option<u64>) -> io::Result<()> {
    let slot = game_dir.join(SLOT);
    if slot.is_dir() {
        let history = game_dir.join(HISTORY);
        make_dirs(&history)?;
        let entry = history.join(unused_history_name(game_dir));
        fs::rename(&slot, &entry)?;
        if btrfs::is_subvolume(&entry) {
            // Owner only; a card from another system keeps a writable entry (no harm: nothing
            // writes there) and is retried by the next repair.
            let _ = btrfs::set_readonly(&entry, true);
        }
        if let (Some(session), Some(name)) = (session, entry.file_name().and_then(|n| n.to_str())) {
            let mut sessions = read_sessions(game_dir);
            sessions.insert(name.to_string(), session);
            let _ = write_sessions(game_dir, &sessions);
        }
        fsync_dir(&history);
    }
    fs::rename(game_dir.join(SLOT_NEW), &slot)?;
    fsync_dir(game_dir);
    Ok(())
}

/// The history name for the version in `save/`: its `last_played` (UTC), moved on to just after
/// the newest entry when it isn't later than that.
fn unused_history_name(game_dir: &Path) -> String {
    let mut t = read_meta(game_dir)
        .and_then(|m| unix_of(&m.last_played))
        .or_else(|| {
            let m = fs::metadata(game_dir.join(SLOT)).ok()?;
            let s = m
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some(s.as_secs())
        })
        .unwrap_or(0);
    // Names stay in the order the versions were replaced: never at or before the newest entry.
    if let Some(newest) = history_names(game_dir)
        .last()
        .and_then(|n| parse_history_name(n))
    {
        t = t.max(newest + 1);
    }
    history_name(t)
}

/// `YYYYMMDDTHHMMSSZ`.
fn history_name(unix: u64) -> String {
    let d = zircon_media::time::from_unix(unix).to_string();
    d.chars().filter(|c| !matches!(c, '-' | ':')).collect()
}

/// Unix seconds of a history name, `None` if it isn't one.
fn parse_history_name(name: &str) -> Option<u64> {
    let b = name.as_bytes();
    let ok = b.len() == 16
        && b[8] == b'T'
        && b[15] == b'Z'
        && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit);
    if !ok {
        return None;
    }
    let n = |r: std::ops::Range<usize>| name[r].parse::<i64>().ok();
    let (y, mo, d) = (n(0..4)?, n(4..6)?, n(6..8)?);
    let (h, mi, s) = (n(9..11)?, n(11..13)?, n(13..15)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    u64::try_from(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s).ok()
}

/// Howard Hinnant's civil-to-days algorithm.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// A TOML datetime as Unix seconds (UTC); `None` without a date.
fn unix_of(dt: &toml::value::Datetime) -> Option<u64> {
    let d = dt.date?;
    let (h, m, s) = dt
        .time
        .map(|t| (t.hour as i64, t.minute as i64, t.second.unwrap_or(0) as i64))
        .unwrap_or((0, 0, 0));
    let mut secs = days_from_civil(d.year as i64, d.month as i64, d.day as i64) * 86400
        + h * 3600
        + m * 60
        + s;
    if let Some(toml::value::Offset::Custom { minutes }) = dt.offset {
        secs -= minutes as i64 * 60;
    }
    u64::try_from(secs).ok()
}

/// The valid entry names in `history/`, oldest first.
fn history_names(game_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(game_dir.join(HISTORY))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| parse_history_name(n).is_some())
        .collect();
    names.sort();
    names
}

fn read_sessions(game_dir: &Path) -> std::collections::BTreeMap<String, u64> {
    fs::read_to_string(game_dir.join(HISTORY).join(SESSIONS_FILE))
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_sessions(
    game_dir: &Path,
    sessions: &std::collections::BTreeMap<String, u64>,
) -> io::Result<()> {
    write_atomic(
        &game_dir.join(HISTORY).join(SESSIONS_FILE),
        toml::to_string(sessions)
            .expect("sessions serialize")
            .as_bytes(),
    )
}

/// Thins out `history/` after a successful save. Kept: the newest entry, and the last entry each
/// earlier play session pushed into history (a game that reports `saved` every few seconds
/// would otherwise fill history with near-identical versions), at most [`HISTORY_KEEP`] entries
/// in all, newest first. An entry whose session is unknown counts as a session of its own.
/// Best effort: the save is done.
fn trim_history(game_dir: &Path) {
    let names = history_names(game_dir);
    let sessions = read_sessions(game_dir);
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    for (i, name) in names.iter().rev().enumerate() {
        let fresh = match sessions.get(name) {
            Some(s) => seen.insert(*s),
            None => true,
        };
        if i == 0 || (fresh && kept.len() < HISTORY_KEEP) {
            kept.push(name.clone());
        }
    }
    for n in names.iter().filter(|n| !kept.contains(n)) {
        let _ = remove_all(&game_dir.join(HISTORY).join(n));
    }
    let remaining: std::collections::BTreeMap<String, u64> = sessions
        .into_iter()
        .filter(|(n, _)| kept.contains(n))
        .collect();
    if !remaining.is_empty() || game_dir.join(HISTORY).join(SESSIONS_FILE).exists() {
        let _ = write_sessions(game_dir, &remaining);
    }
}

/// One earlier version of a save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The folder name, `YYYYMMDDTHHMMSSZ`.
    pub name: String,
    /// When that version was last played (UTC, seconds since 1970).
    pub unix: u64,
    /// The same as an RFC 3339 UTC time (`2026-11-02T18:30:00Z`).
    pub time: String,
}

/// A game's earlier saves, newest first. Sizes are left out on purpose: entries share extents
/// with each other, so a per-entry size says little and walking every entry isn't cheap.
pub fn history(game_dir: &Path) -> Vec<HistoryEntry> {
    history_names(game_dir)
        .into_iter()
        .rev()
        .filter_map(|name| {
            let unix = parse_history_name(&name)?;
            Some(HistoryEntry {
                time: zircon_media::time::from_unix(unix).to_string(),
                unix,
                name,
            })
        })
        .collect()
}

/// Writes a new `save/` through the pull-safe steps. The new save starts as a copy (snapshot)
/// of `base` (default: the current save, or empty) and, with `content`, is then made equal to
/// that folder. The previous save goes to `history/`. Call [`syncfs`] afterwards.
fn write_save(
    game_dir: &Path,
    base: Option<&Path>,
    content: Option<&Path>,
    session: Option<u64>,
) -> io::Result<()> {
    make_dirs(game_dir)?;
    if let Some(saves) = game_dir.parent() {
        open_up(saves, true);
    }
    repair(game_dir)?;
    let on_btrfs = is_btrfs(game_dir);
    let tmp = game_dir.join(SLOT_TMP);
    let current = game_dir.join(SLOT);
    match base.or(current.is_dir().then_some(current.as_path())) {
        Some(b) => clone_tree(b, &tmp, on_btrfs)?,
        None => new_empty(&tmp, on_btrfs)?,
    }
    if let Some(c) = content {
        sync_tree(c, &tmp)?;
    }
    fsync_dir(&tmp);
    fs::rename(&tmp, game_dir.join(SLOT_NEW))?;
    fsync_dir(game_dir);
    finish_swap(game_dir, session)?;
    trim_history(game_dir);
    Ok(())
}

/// Writes `staging` as the new `<game_dir>/save/`; the previous save goes to `history/`.
/// Pull-safe: see the format doc. Call [`syncfs`] afterwards.
pub fn sync(staging: &Path, game_dir: &Path) -> io::Result<()> {
    write_save(game_dir, None, Some(staging), None)
}

/// [`sync`] for a write made during a play `session` (any id, one per launch of the game, for
/// example its start time). History keeps only the last version each session pushed into it.
pub fn sync_in_session(staging: &Path, game_dir: &Path, session: u64) -> io::Result<()> {
    write_save(game_dir, None, Some(staging), Some(session))
}

/// Restores a history entry of a game at a location: written as a new save through the normal
/// steps, so the save it replaces goes to `history/` too. Its `last_played` becomes now.
pub fn restore(location: &SaveLocation, cart_id: &str, entry: &str) -> io::Result<()> {
    location.check_writable()?;
    let game_dir = location.game_dir(cart_id);
    repair(&game_dir)?;
    if parse_history_name(entry).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a history entry",
        ));
    }
    let path = game_dir.join(HISTORY).join(entry);
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "that earlier save is gone",
        ));
    }
    write_save(&game_dir, Some(&path), None, None)?;
    if let Some(mut meta) = read_meta(&game_dir) {
        meta.last_played = zircon_media::time::now();
        write_meta(&game_dir, &meta)?;
    }
    syncfs(&location.root)
}

/// The current save folder of a game at a location, after repairing it; `None` if there is none.
pub fn current_slot(game_dir: &Path) -> io::Result<Option<PathBuf>> {
    if !game_dir.is_dir() {
        return Ok(None);
    }
    repair(game_dir)?;
    let slot = game_dir.join(SLOT);
    Ok(slot.is_dir().then_some(slot))
}

/// `saves/<cart-id>/meta.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub title: String,
    pub last_played: toml::value::Datetime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

pub fn read_meta(game_dir: &Path) -> Option<Meta> {
    toml::from_str(&fs::read_to_string(game_dir.join("meta.toml")).ok()?).ok()
}

/// The icon file name inside a game's folder on a card (`meta.toml`'s `icon`).
pub const ICON_FILE: &str = "icon.png";

/// The icon of a save, as an absolute path: `meta.icon` when it names an existing `.png` that
/// sits directly in the game folder (no `..`, no absolute path).
fn valid_icon(game_dir: &Path, meta: Option<&Meta>) -> Option<PathBuf> {
    let name = Path::new(meta?.icon.as_deref()?);
    let mut parts = name.components();
    let (Some(std::path::Component::Normal(file)), None) = (parts.next(), parts.next()) else {
        return None;
    };
    let is_png = Path::new(file)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let path = game_dir.join(file);
    (is_png && path.is_file()).then_some(path)
}

/// Writes `data` to `path` unless the file already holds exactly that.
fn write_if_changed(path: &Path, data: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    write_atomic(path, data)
}

pub fn write_meta(game_dir: &Path, meta: &Meta) -> io::Result<()> {
    write_atomic(
        &game_dir.join("meta.toml"),
        toml::to_string(meta).expect("meta serializes").as_bytes(),
    )
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = File::create(&tmp)?;
        io::Write::write_all(&mut f, data)?;
        f.sync_all()?;
    }
    open_up(&tmp, false);
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        fsync_dir(dir);
    }
    Ok(())
}

/// One game's saves at a location, for the save manager.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveEntry {
    pub cart_id: String,
    pub meta: Option<Meta>,
    /// How many earlier versions are in `history/`.
    pub history: usize,
    /// The save's icon, when its meta names a valid PNG in the game folder.
    pub icon: Option<PathBuf>,
}

/// Every game with a save at `location`, repairing interrupted syncs on the way.
pub fn list_saves(location: &SaveLocation) -> Vec<SaveEntry> {
    let Ok(entries) = fs::read_dir(location.root.join("saves")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let Some(id) = e
            .file_name()
            .to_str()
            .and_then(zircon_media::game_id::GameId::from_save_folder)
            .map(|g| g.save_folder())
        else {
            continue;
        };
        let game_dir = e.path();
        if matches!(current_slot(&game_dir), Ok(Some(_))) {
            let meta = read_meta(&game_dir);
            out.push(SaveEntry {
                icon: valid_icon(&game_dir, meta.as_ref()),
                meta,
                history: history_names(&game_dir).len(),
                cart_id: id,
            });
        }
    }
    out.sort_by(|a, b| {
        let t = |e: &SaveEntry| {
            e.meta
                .as_ref()
                .map(|m| m.title.to_lowercase())
                .unwrap_or_default()
        };
        t(a).cmp(&t(b))
    });
    out
}

/// Copies a game's save (`save/`, `meta.toml`, the icon) from one location to another, pull-safe
/// like any sync: the target's previous save (if any) goes to its `history/`. The source's
/// history is not copied: history stays with its card.
pub fn copy_save(from: &SaveLocation, to: &SaveLocation, cart_id: &str) -> io::Result<()> {
    to.check_writable()?;
    let src = from.game_dir(cart_id);
    let slot = current_slot(&src)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no save to copy"))?;
    let dst = to.game_dir(cart_id);
    sync(&slot, &dst)?;
    if let Some(meta) = read_meta(&src) {
        if let Some(icon) = valid_icon(&src, Some(&meta))
            && let Some(name) = icon.file_name()
        {
            write_if_changed(&dst.join(name), &fs::read(&icon)?)?;
        }
        write_meta(&dst, &meta)?;
    }
    syncfs(&to.root)
}

/// Deletes a game's save and its history from a location.
pub fn delete_save(location: &SaveLocation, cart_id: &str) -> io::Result<()> {
    remove_all(&location.game_dir(cart_id))?;
    syncfs(&location.root)
}

/// The state file next to a staging folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagingState {
    /// Staging holds saves that aren't on any save location yet.
    pub dirty: bool,
    /// Where they were going (a [`SaveLocation::tag`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// One card slot's staging folder (`<base>/<cart-id>/slot<n>/`; slot 1 is the game's
/// `--save-dir`) with its state file (`slot<n>.toml`) and meta file (`slot<n>.meta.toml`) next
/// to it.
#[derive(Debug, Clone)]
pub struct Staging {
    pub cart_id: String,
    pub slot: u8,
    pub dir: PathBuf,
    state_path: PathBuf,
    pub state: StagingState,
    /// The play session writing this staging (see [`sync_in_session`]); `None` outside a game.
    pub session: Option<u64>,
}

/// What [`Staging::prepare`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prepared {
    /// No saves anywhere: staging is empty.
    Fresh,
    /// Staging now holds a copy of the location's saves.
    Loaded,
    /// Staging had unsynced saves, which are newer than any copy: kept.
    KeptUnsynced,
}

impl Staging {
    pub fn open(base: &Path, cart_id: &str, slot: u8) -> io::Result<Self> {
        let game = staging_root(base, cart_id);
        let dir = game.join(format!("slot{slot}"));
        fs::create_dir_all(&dir)?;
        let state_path = game.join(format!("slot{slot}.toml"));
        let state = fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default();
        Ok(Staging {
            cart_id: cart_id.into(),
            slot,
            dir,
            state_path,
            state,
            session: None,
        })
    }

    fn save_state(&self) -> io::Result<()> {
        write_atomic(
            &self.state_path,
            toml::to_string(&self.state)
                .expect("state serializes")
                .as_bytes(),
        )
    }

    fn meta_path(&self) -> PathBuf {
        self.state_path.with_extension("meta.toml")
    }

    /// Remembers the game's meta (title...); every later sync writes it to the save
    /// location, including syncs that happen after the game has quit.
    pub fn set_meta(&self, meta: &Meta) -> io::Result<()> {
        write_atomic(
            &self.meta_path(),
            toml::to_string(meta).expect("meta serializes").as_bytes(),
        )
    }

    fn icon_path(&self) -> PathBuf {
        self.state_path.with_extension("icon.png")
    }

    /// Remembers the disc's `art/icon.png` (or forgets it with `None`); every later sync writes
    /// it to the save location as `icon.png` and sets `icon` in the save's meta.
    pub fn set_icon(&self, disc_icon: Option<&Path>) -> io::Result<()> {
        match disc_icon.map(fs::read) {
            Some(Ok(data)) => write_if_changed(&self.icon_path(), &data),
            _ => match fs::remove_file(self.icon_path()) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
    }

    /// The game's title from the remembered meta, if any.
    pub fn title(&self) -> Option<String> {
        toml::from_str::<Meta>(&fs::read_to_string(self.meta_path()).ok()?)
            .ok()
            .map(|m| m.title)
    }

    pub fn mark_dirty(&mut self, target: Option<String>) -> io::Result<()> {
        self.state.dirty = true;
        if target.is_some() {
            self.state.target = target;
        }
        self.save_state()
    }

    pub fn mark_clean(&mut self, target: String) -> io::Result<()> {
        self.state = StagingState {
            dirty: false,
            target: Some(target),
        };
        self.save_state()
    }

    /// Gets staging ready for a session that saves to `location_game_dir`.
    pub fn prepare(&mut self, location_game_dir: Option<&Path>) -> io::Result<Prepared> {
        if self.state.dirty {
            return Ok(Prepared::KeptUnsynced);
        }
        remove_all(&self.dir)?;
        fs::create_dir_all(&self.dir)?;
        let slot = match location_game_dir {
            Some(g) => current_slot(g)?,
            None => None,
        };
        match slot {
            Some(slot) => {
                copy_tree(&slot, &self.dir)?;
                Ok(Prepared::Loaded)
            }
            None => Ok(Prepared::Fresh),
        }
    }

    /// Replaces staging with the save at `location` (empty if it has none) and marks it clean.
    /// The caller makes sure staging holds nothing unsynced first.
    pub fn load_from(&mut self, location: &SaveLocation) -> io::Result<Prepared> {
        self.state.dirty = false;
        let r = self.prepare(Some(&location.game_dir(&self.cart_id)))?;
        self.mark_clean(location.tag())?;
        Ok(r)
    }

    /// Syncs staging to `location` and marks it clean, or marks it dirty if that fails.
    pub fn sync_to(&mut self, location: &SaveLocation) -> io::Result<()> {
        let game_dir = location.game_dir(&self.cart_id);
        let icon = fs::read(self.icon_path()).ok();
        let meta = fs::read_to_string(self.meta_path()).ok().map(|raw| {
            // With an icon, the saved meta names it.
            match (&icon, toml::from_str::<Meta>(&raw)) {
                (Some(_), Ok(mut m)) => {
                    m.icon = Some(ICON_FILE.into());
                    toml::to_string(&m).expect("meta serializes")
                }
                _ => raw,
            }
            .into_bytes()
        });
        let result = location
            .check_writable()
            .and_then(|_| match self.session {
                Some(s) => sync_in_session(&self.dir, &game_dir, s),
                None => sync(&self.dir, &game_dir),
            })
            .and_then(|_| match &icon {
                Some(data) => write_if_changed(&game_dir.join(ICON_FILE), data),
                None => Ok(()),
            })
            .and_then(|_| match &meta {
                Some(m) => write_atomic(&game_dir.join("meta.toml"), m),
                None => Ok(()),
            })
            .and_then(|_| syncfs(&location.root));
        match result {
            Ok(()) => self.mark_clean(location.tag()),
            Err(e) => {
                let _ = self.mark_dirty(Some(location.tag()));
                Err(e)
            }
        }
    }
}

/// A game's staging folder, holding every slot's (`<base>/<cart-id>/`). The game may write
/// anywhere in it.
pub fn staging_root(base: &Path, cart_id: &str) -> PathBuf {
    base.join(cart_id)
}

/// Every slot staging folder under `base` holding unsynced saves.
pub fn unsynced(base: &Path) -> Vec<Staging> {
    let Ok(entries) = fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let Some(id) = e
            .file_name()
            .to_str()
            .and_then(zircon_media::game_id::GameId::from_save_folder)
            .map(|g| g.save_folder())
        else {
            continue;
        };
        let Ok(files) = fs::read_dir(e.path()) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name();
            let Some(slot) = name
                .to_str()
                .and_then(|n| n.strip_prefix("slot")?.strip_suffix(".toml"))
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|&n| n >= 1)
            else {
                continue;
            };
            if let Ok(s) = Staging::open(base, &id, slot)
                && s.state.dirty
            {
                out.push(s);
            }
        }
    }
    out.sort_by_key(|s| (s.cart_id.clone(), s.slot));
    out
}

/// Writes a new name into the `card.toml` at `root`, keeping everything else in it.
pub fn rename_card(root: &Path, name: &str) -> io::Result<()> {
    let path = root.join("card.toml");
    let mut card: toml::Table = fs::read_to_string(&path)?
        .parse()
        .map_err(io::Error::other)?;
    card.insert("name".into(), name.into());
    write_atomic(&path, card.to_string().as_bytes())?;
    syncfs(root)
}

/// The console's internal memory card at `root`, created on first use.
pub fn internal_card(root: &Path) -> io::Result<SaveLocation> {
    fs::create_dir_all(root)?;
    if CardManifest::load(root).is_err() {
        write_atomic(
            &root.join("card.toml"),
            CardManifest::new("Internal memory").to_toml().as_bytes(),
        )?;
    }
    Ok(SaveLocation {
        kind: LocationKind::Internal,
        root: root.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// A scratch folder on the developer's btrfs home (never /tmp, a RAM disk), deleted with
    /// [`remove_all`] because plain `remove_dir_all` can't delete read-only history subvolumes.
    struct TestDir(PathBuf);

    impl TestDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = remove_all(&self.0);
        }
    }

    /// A fresh scratch folder on btrfs, or `None` (after saying so) when the home isn't btrfs.
    fn test_dir() -> Option<TestDir> {
        let base = PathBuf::from(std::env::var_os("HOME")?).join(".cache/zircon-saves-test");
        fs::create_dir_all(&base).ok()?;
        if !is_btrfs(&base) {
            println!("SKIPPED: not btrfs ({})", base.display());
            return None;
        }
        let dir = tempfile::Builder::new().tempdir_in(&base).ok()?;
        Some(TestDir(dir.keep()))
    }

    fn card_at(root: PathBuf, id: &str) -> SaveLocation {
        SaveLocation {
            kind: LocationKind::Card {
                id: id.into(),
                name: id.to_uppercase(),
            },
            root,
        }
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    fn staging_with(dir: &Path, value: &str) {
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("counter.txt"), value).unwrap();
        fs::write(dir.join("sub/b.bin"), value).unwrap();
        fs::write(dir.join("half.tmp"), "partial").unwrap();
    }

    fn meta_at(unix: u64) -> Meta {
        Meta {
            title: "Game".into(),
            last_played: zircon_media::time::from_unix(unix),
            icon: None,
        }
    }

    /// The physical address of a file's first extent (`FS_IOC_FIEMAP`): equal addresses in two
    /// subvolumes mean the data is shared.
    fn first_extent(path: &Path) -> u64 {
        #[repr(C)]
        struct Fiemap {
            start: u64,
            length: u64,
            flags: u32,
            mapped: u32,
            count: u32,
            reserved: u32,
            // one `struct fiemap_extent`
            logical: u64,
            physical: u64,
            ext_length: u64,
            _reserved64: [u64; 2],
            ext_flags: u32,
            _reserved: [u32; 3],
        }
        let f = File::open(path).unwrap();
        let mut m: Fiemap = unsafe { std::mem::zeroed() };
        m.length = u64::MAX;
        m.flags = 1; // FIEMAP_FLAG_SYNC
        m.count = 1;
        let r = unsafe { libc::ioctl(f.as_raw_fd(), 0xC020_660B_u32 as _, &mut m as *mut Fiemap) };
        assert_eq!(r, 0, "FIEMAP failed");
        assert_eq!(m.mapped, 1, "{} has no extent", path.display());
        m.physical
    }

    /// `len` bytes that don't compress (a seeded xorshift), so files get real extents.
    fn noise(seed: u64, len: usize) -> Vec<u8> {
        let mut x = 0x2545_f491_4f6c_dd1d ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn history_names_round_trip() {
        for t in [0, 951_782_400, 1_793_644_200, 4_102_444_799] {
            assert_eq!(parse_history_name(&history_name(t)), Some(t));
        }
        assert_eq!(history_name(1_793_644_200), "20261102T183000Z");
        for bad in [
            "",
            "save",
            "20261102T183000",
            "2026110XT183000Z",
            "20261302T183000Z",
        ] {
            assert_eq!(parse_history_name(bad), None, "{bad}");
        }
        let dt: toml::value::Datetime = "2026-11-02T20:30:00+02:00".parse().unwrap();
        assert_eq!(unix_of(&dt), Some(1_793_644_200));
    }

    #[test]
    fn writes_keep_history_and_share_extents() {
        let Some(t) = test_dir() else { return };
        let (staging, game) = (t.path().join("staging"), t.path().join("card/saves/x"));
        fs::create_dir_all(&staging).unwrap();
        // 256 KiB that doesn't compress, written once: it must stay shared in every version.
        let big = noise(0, 256 * 1024);
        fs::write(staging.join("big.bin"), big).unwrap();
        staging_with(&staging, "1");
        fs::write(staging.join("changing.bin"), noise(1, 64 * 1024)).unwrap();
        sync(&staging, &game).unwrap();
        assert!(btrfs::is_subvolume(&game.join("save")));
        assert!(!game.join("history").exists());
        write_meta(&game, &meta_at(1_793_644_200)).unwrap();

        staging_with(&staging, "2");
        fs::write(staging.join("changing.bin"), noise(2, 64 * 1024)).unwrap();
        sync(&staging, &game).unwrap();
        write_meta(&game, &meta_at(1_793_647_800)).unwrap();
        staging_with(&staging, "3");
        fs::write(staging.join("changing.bin"), noise(3, 64 * 1024)).unwrap();
        sync(&staging, &game).unwrap();

        assert_eq!(read(&game.join("save/counter.txt")), "3");
        assert_eq!(read(&game.join("save/sub/b.bin")), "3");
        assert!(!game.join("save/half.tmp").exists());
        let h = history(&game);
        let names: Vec<_> = h.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["20261102T193000Z", "20261102T183000Z"]);
        assert_eq!(h[1].time, "2026-11-02T18:30:00Z");
        assert_eq!(
            read(&game.join("history/20261102T183000Z/counter.txt")),
            "1"
        );
        assert_eq!(
            read(&game.join("history/20261102T193000Z/counter.txt")),
            "2"
        );
        for e in &h {
            let p = game.join("history").join(&e.name);
            assert!(btrfs::is_subvolume(&p));
            assert!(btrfs::is_readonly(&p).unwrap(), "{}", e.name);
            assert_eq!(
                first_extent(&p.join("big.bin")),
                first_extent(&game.join("save/big.bin")),
                "unchanged file is shared with {}",
                e.name
            );
            assert_ne!(
                first_extent(&p.join("changing.bin")),
                first_extent(&game.join("save/changing.bin"))
            );
        }
        // No leftovers, and everything is open to everyone.
        let mut top: Vec<_> = fs::read_dir(&game)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        top.sort();
        assert_eq!(top, ["history", "meta.toml", "save"]);
        let mode = |p: &Path| fs::metadata(p).unwrap().mode() & 0o777;
        assert_eq!(mode(&game.join("save")), 0o777);
        assert_eq!(mode(&game.join("save/sub")), 0o777);
        assert_eq!(mode(&game.join("save/counter.txt")), 0o666);
        assert_eq!(mode(&game.join("meta.toml")), 0o666);
        assert_eq!(mode(&game.join("history")), 0o777);
    }

    /// Makes `dir` a subvolume holding `counter.txt` = `value`.
    fn subvol(dir: &Path, value: &str) {
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        btrfs::create_subvolume(dir).unwrap();
        fs::write(dir.join("counter.txt"), value).unwrap();
    }

    fn game_dir(t: &TestDir) -> PathBuf {
        let g = t.path().join("g");
        fs::create_dir_all(&g).unwrap();
        g
    }

    #[test]
    fn repairs_every_interruption_point() {
        let Some(t) = test_dir() else { return };
        let old = "20261102T183000Z";

        // save.tmp: copy interrupted, delete it; the old save stays.
        let g = game_dir(&t);
        subvol(&g.join("save"), "old");
        subvol(&g.join("save.tmp"), "half");
        assert_eq!(repair(&g).unwrap(), Repair::DiscardedIncomplete);
        assert_eq!(read(&g.join("save/counter.txt")), "old");
        assert!(!g.join("save.tmp").exists());
        assert!(!g.join("history").exists());
        assert_eq!(repair(&g).unwrap(), Repair::Nothing);
        remove_all(&g).unwrap();

        // save.new and save: finish the swap; the old save is a read-only history entry.
        let g = game_dir(&t);
        subvol(&g.join("save"), "old");
        subvol(&g.join("save.new"), "new");
        write_meta(&g, &meta_at(1_793_644_200)).unwrap();
        assert_eq!(repair(&g).unwrap(), Repair::FinishedSwap);
        assert_eq!(read(&g.join("save/counter.txt")), "new");
        assert_eq!(
            read(&g.join("history").join(old).join("counter.txt")),
            "old"
        );
        assert!(btrfs::is_readonly(&g.join("history").join(old)).unwrap());
        assert!(!g.join("save.new").exists());
        remove_all(&g).unwrap();

        // save.new, no save: rename it.
        let g = game_dir(&t);
        subvol(&g.join("save.new"), "new");
        assert_eq!(repair(&g).unwrap(), Repair::FinishedSwap);
        assert_eq!(read(&g.join("save/counter.txt")), "new");
        assert!(history(&g).is_empty());
        remove_all(&g).unwrap();

        // Mid-swap: the old save already moved to history but is still writable.
        let g = game_dir(&t);
        subvol(&g.join("history").join(old), "old");
        subvol(&g.join("save.new"), "new");
        assert_eq!(repair(&g).unwrap(), Repair::FinishedSwap);
        assert_eq!(read(&g.join("save/counter.txt")), "new");
        assert!(btrfs::is_readonly(&g.join("history").join(old)).unwrap());
        remove_all(&g).unwrap();

        // A writable subvolume in history: make it read-only.
        let g = game_dir(&t);
        subvol(&g.join("save"), "cur");
        subvol(&g.join("history").join(old), "old");
        assert!(!btrfs::is_readonly(&g.join("history").join(old)).unwrap());
        assert_eq!(repair(&g).unwrap(), Repair::MadeReadOnly);
        assert!(btrfs::is_readonly(&g.join("history").join(old)).unwrap());
        assert_eq!(repair(&g).unwrap(), Repair::Nothing);
    }

    #[test]
    fn pulled_mid_write_leaves_the_old_save() {
        let Some(t) = test_dir() else { return };
        let (staging, game) = (t.path().join("staging"), t.path().join("saves/x"));
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("counter.txt"), "1").unwrap();
        sync(&staging, &game).unwrap();
        // The write got as far as a half-filled save.tmp when the card was pulled.
        btrfs::snapshot(&game.join("save"), &game.join("save.tmp")).unwrap();
        fs::write(game.join("save.tmp/counter.txt"), "2-partial").unwrap();
        assert_eq!(current_slot(&game).unwrap().unwrap(), game.join("save"));
        assert_eq!(read(&game.join("save/counter.txt")), "1");
        assert!(!game.join("save.tmp").exists());
        assert!(history(&game).is_empty());
    }

    #[test]
    fn restore_keeps_the_replaced_save() {
        let Some(t) = test_dir() else { return };
        let card = card_at(t.path().join("card"), "a");
        let game = card.game_dir("gog-1");
        let staging = t.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        for (i, v) in ["one", "two", "three"].iter().enumerate() {
            fs::write(staging.join("counter.txt"), v).unwrap();
            sync(&staging, &game).unwrap();
            write_meta(&game, &meta_at(1_793_644_200 + 600 * i as u64)).unwrap();
        }
        let h = history(&game);
        assert_eq!(h.len(), 2);
        let oldest = h.last().unwrap().name.clone();
        assert_eq!(
            read(&game.join("history").join(&oldest).join("counter.txt")),
            "one"
        );

        restore(&card, "gog-1", &oldest).unwrap();
        assert_eq!(read(&game.join("save/counter.txt")), "one");
        let after = history(&game);
        assert_eq!(after.len(), 3, "the replaced save is kept");
        let kept: Vec<_> = after
            .iter()
            .map(|e| read(&game.join("history").join(&e.name).join("counter.txt")))
            .collect();
        assert_eq!(kept, ["three", "two", "one"]);
        assert!(unix_of(&read_meta(&game).unwrap().last_played).unwrap() > 1_793_644_200 + 3600);
        assert!(restore(&card, "gog-1", "nope").is_err());
        assert!(restore(&card, "gog-1", "../save").is_err());
        assert!(restore(&card, "gog-1", "20000101T000000Z").is_err());
    }

    #[test]
    fn history_is_trimmed_to_the_newest() {
        let Some(t) = test_dir() else { return };
        let (staging, game) = (t.path().join("staging"), t.path().join("saves/x"));
        fs::create_dir_all(&staging).unwrap();
        let total = HISTORY_KEEP + 4;
        for i in 0..total {
            fs::write(staging.join("counter.txt"), i.to_string()).unwrap();
            sync(&staging, &game).unwrap();
        }
        let h = history(&game);
        assert_eq!(h.len(), HISTORY_KEEP);
        let value =
            |e: &HistoryEntry| read(&game.join("history").join(&e.name).join("counter.txt"));
        assert_eq!(value(&h[0]), (total - 2).to_string());
        assert_eq!(
            value(&h[HISTORY_KEEP - 1]),
            (total - 1 - HISTORY_KEEP).to_string()
        );
        assert_eq!(
            read(&game.join("save/counter.txt")),
            (total - 1).to_string()
        );
    }

    #[test]
    fn history_keeps_the_last_entry_of_each_session() {
        let Some(t) = test_dir() else { return };
        let (staging, game) = (t.path().join("staging"), t.path().join("saves/x"));
        fs::create_dir_all(&staging).unwrap();
        let write = |i: usize, session: u64| {
            fs::write(staging.join("counter.txt"), i.to_string()).unwrap();
            sync_in_session(&staging, &game, session).unwrap();
        };
        // 30 writes in one session, then one in the next: history holds the entry the second
        // session pushed (the newest) and the last one the first session pushed.
        for i in 0..30 {
            write(i, 1000);
        }
        assert_eq!(
            history(&game).len(),
            1,
            "one session, one entry (the newest)"
        );
        write(30, 2000);
        let h = history(&game);
        assert_eq!(h.len(), 2);
        let value =
            |e: &HistoryEntry| read(&game.join("history").join(&e.name).join("counter.txt"));
        assert_eq!((value(&h[0]), value(&h[1])), ("29".into(), "28".into()));
        assert_eq!(read(&game.join("save/counter.txt")), "30");
        // Sessions beyond the limit drop off, oldest first.
        for s in 0..(HISTORY_KEEP as u64 + 3) {
            write(100 + s as usize, 3000 + s);
            write(200 + s as usize, 3000 + s);
        }
        assert_eq!(history(&game).len(), HISTORY_KEEP);
        let sessions = read_sessions(&game);
        assert!(sessions.len() <= HISTORY_KEEP);
    }

    #[test]
    fn plain_folders_where_there_is_no_btrfs() {
        // /tmp is a RAM disk: not btrfs.
        let t = tempfile::tempdir().unwrap();
        if is_btrfs(t.path()) {
            println!("SKIPPED: /tmp is btrfs here");
            return;
        }
        let internal = SaveLocation {
            kind: LocationKind::Internal,
            root: t.path().join("internal"),
        };
        let game = internal.game_dir("gog-1");
        let staging = t.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        for (i, v) in ["1", "2", "3"].iter().enumerate() {
            fs::write(staging.join("counter.txt"), v).unwrap();
            sync(&staging, &game).unwrap();
            write_meta(&game, &meta_at(1_793_644_200 + 60 * i as u64)).unwrap();
        }
        assert_eq!(read(&game.join("save/counter.txt")), "3");
        let h = history(&game);
        assert_eq!(h.len(), 2);
        assert_eq!(
            read(&game.join("history").join(&h[0].name).join("counter.txt")),
            "2"
        );
        restore(&internal, "gog-1", &h[1].name).unwrap();
        assert_eq!(read(&game.join("save/counter.txt")), "1");
        assert_eq!(history(&game).len(), 3);

        // A memory card that isn't btrfs is refused, and the save stays unsynced.
        let card = card_at(t.path().join("card"), "a");
        fs::create_dir_all(&card.root).unwrap();
        assert!(card.check_writable().is_err());
        let mut s = Staging::open(&t.path().join("st"), "gog-1", 1).unwrap();
        fs::write(s.dir.join("counter.txt"), "x").unwrap();
        assert!(s.sync_to(&card).is_err());
        assert!(
            Staging::open(&t.path().join("st"), "gog-1", 1)
                .unwrap()
                .state
                .dirty
        );
        assert!(!card.game_dir("gog-1").exists());
        assert!(copy_save(&internal, &card, "gog-1").is_err());
        assert!(restore(&card, "gog-1", &h[0].name).is_err());
    }

    #[test]
    fn staging_keeps_unsynced_saves() {
        let Some(t) = test_dir() else { return };
        let base = t.path().join("staging");
        let id = "gog-1453375253";
        let card = SaveLocation {
            kind: LocationKind::Card {
                id: "c".into(),
                name: "C".into(),
            },
            root: t.path().join("card"),
        };
        let mut s = Staging::open(&base, id, 1).unwrap();
        assert_eq!(
            s.prepare(Some(&card.game_dir(id))).unwrap(),
            Prepared::Fresh
        );
        fs::write(s.dir.join("counter.txt"), "5").unwrap();
        s.sync_to(&card).unwrap();
        assert!(!s.state.dirty);

        // Next session loads from the card.
        fs::write(s.dir.join("counter.txt"), "junk").unwrap();
        let mut s = Staging::open(&base, id, 1).unwrap();
        assert_eq!(
            s.prepare(Some(&card.game_dir(id))).unwrap(),
            Prepared::Loaded
        );
        assert_eq!(read(&s.dir.join("counter.txt")), "5");

        // Card pulled: the save stays in staging, dirty, and wins at the next start.
        fs::write(s.dir.join("counter.txt"), "9").unwrap();
        s.mark_dirty(Some(card.tag())).unwrap();
        assert_eq!(unsynced(&base).len(), 1);
        let mut s = Staging::open(&base, id, 1).unwrap();
        assert_eq!(
            s.prepare(Some(&card.game_dir(id))).unwrap(),
            Prepared::KeptUnsynced
        );
        assert_eq!(read(&s.dir.join("counter.txt")), "9");
        let meta = Meta {
            title: "T".into(),
            last_played: zircon_media::time::now(),
            icon: None,
        };
        s.set_meta(&meta).unwrap();
        s.sync_to(&card).unwrap();
        assert_eq!(read_meta(&card.game_dir(id)), Some(meta));
        assert_eq!(read(&card.game_dir(id).join("save/counter.txt")), "9");
        let h = history(&card.game_dir(id));
        assert_eq!(h.len(), 1);
        assert_eq!(
            read(
                &card
                    .game_dir(id)
                    .join("history")
                    .join(&h[0].name)
                    .join("counter.txt")
            ),
            "5"
        );
        assert!(unsynced(&base).is_empty());

        // A second card slot has its own staging, and its own unsynced state.
        let mut s2 = Staging::open(&base, id, 2).unwrap();
        assert_eq!(s2.dir, base.join(id).join("slot2"));
        fs::write(s2.dir.join("counter.txt"), "2").unwrap();
        s2.mark_dirty(Some(card.tag())).unwrap();
        let u = unsynced(&base);
        assert_eq!((u.len(), u[0].slot), (1, 2));
        assert!(!Staging::open(&base, id, 1).unwrap().state.dirty);
    }

    #[test]
    fn sync_failure_marks_dirty() {
        let Some(t) = test_dir() else { return };
        let base = t.path().join("staging");
        let id = "gog-1453375253";
        let gone = SaveLocation {
            kind: LocationKind::Internal,
            root: PathBuf::from("/proc/no-such-card"),
        };
        let mut s = Staging::open(&base, id, 1).unwrap();
        fs::write(s.dir.join("counter.txt"), "1").unwrap();
        assert!(s.sync_to(&gone).is_err());
        assert!(Staging::open(&base, id, 1).unwrap().state.dirty);
    }

    #[test]
    fn save_manager_copy_and_delete() {
        let Some(t) = test_dir() else { return };
        let id = "gog-1453375253";
        let a = SaveLocation {
            kind: LocationKind::Card {
                id: "a".into(),
                name: "A".into(),
            },
            root: t.path().join("a"),
        };
        let b = SaveLocation {
            kind: LocationKind::Card {
                id: "b".into(),
                name: "B".into(),
            },
            root: t.path().join("b"),
        };
        let staging = t.path().join("staging");
        staging_with(&staging, "7");
        sync(&staging, &a.game_dir(id)).unwrap();
        let meta = Meta {
            title: "Game".into(),
            last_played: zircon_media::time::now(),
            icon: None,
        };
        write_meta(&a.game_dir(id), &meta).unwrap();
        fs::create_dir_all(a.root.join("saves/Not_A_Game")).unwrap();
        assert_eq!(list_saves(&a).len(), 1);
        assert!(list_saves(&b).is_empty());
        copy_save(&a, &b, id).unwrap();
        let on_b = list_saves(&b);
        assert_eq!(on_b[0].meta.as_ref().unwrap().title, "Game");
        assert_eq!(read(&b.game_dir(id).join("save/counter.txt")), "7");
        delete_save(&a, id).unwrap();
        assert!(list_saves(&a).is_empty());
        assert!(copy_save(&a, &b, id).is_err());
    }

    fn icon_fixture(t: &Path) -> (SaveLocation, Staging, PathBuf) {
        let card = SaveLocation {
            kind: LocationKind::Card {
                id: "a".into(),
                name: "A".into(),
            },
            root: t.join("card"),
        };
        let s = Staging::open(&t.join("staging"), "gog-1453375253", 1).unwrap();
        fs::write(s.dir.join("counter.txt"), "1").unwrap();
        s.set_meta(&Meta {
            title: "T".into(),
            last_played: zircon_media::time::now(),
            icon: None,
        })
        .unwrap();
        let disc_icon = t.join("disc-icon.png");
        fs::write(&disc_icon, b"\x89PNG-one").unwrap();
        (card, s, disc_icon)
    }

    #[test]
    fn save_gets_the_disc_icon() {
        let Some(t) = test_dir() else { return };
        let (card, mut s, disc_icon) = icon_fixture(t.path());
        let dir = card.game_dir("gog-1453375253");
        s.set_icon(Some(&disc_icon)).unwrap();
        s.sync_to(&card).unwrap();
        assert_eq!(fs::read(dir.join("icon.png")).unwrap(), b"\x89PNG-one");
        assert_eq!(read_meta(&dir).unwrap().icon.as_deref(), Some("icon.png"));
        assert_eq!(list_saves(&card)[0].icon, Some(dir.join("icon.png")));

        // Unchanged: not rewritten (a rewrite would give a new inode).
        use std::os::unix::fs::MetadataExt;
        let ino = fs::metadata(dir.join("icon.png")).unwrap().ino();
        s.sync_to(&card).unwrap();
        assert_eq!(fs::metadata(dir.join("icon.png")).unwrap().ino(), ino);

        // Changed: replaced.
        fs::write(&disc_icon, b"\x89PNG-two").unwrap();
        s.set_icon(Some(&disc_icon)).unwrap();
        s.sync_to(&card).unwrap();
        assert_eq!(fs::read(dir.join("icon.png")).unwrap(), b"\x89PNG-two");

        // The icon survives copying the save to another card.
        let other = SaveLocation {
            kind: LocationKind::Card {
                id: "b".into(),
                name: "B".into(),
            },
            root: t.path().join("other"),
        };
        copy_save(&card, &other, "gog-1453375253").unwrap();
        let on_other = list_saves(&other);
        assert_eq!(
            fs::read(on_other[0].icon.as_ref().unwrap()).unwrap(),
            b"\x89PNG-two"
        );
    }

    #[test]
    fn no_disc_icon_means_no_icon_key() {
        let Some(t) = test_dir() else { return };
        let (card, mut s, _) = icon_fixture(t.path());
        s.set_icon(None).unwrap();
        s.sync_to(&card).unwrap();
        let dir = card.game_dir("gog-1453375253");
        assert!(!dir.join("icon.png").exists());
        assert!(
            !fs::read_to_string(dir.join("meta.toml"))
                .unwrap()
                .contains("icon")
        );
        assert_eq!(list_saves(&card)[0].icon, None);
    }

    #[test]
    fn bad_meta_icons_are_ignored() {
        let Some(t) = test_dir() else { return };
        let (card, mut s, _) = icon_fixture(t.path());
        s.sync_to(&card).unwrap();
        let dir = card.game_dir("gog-1453375253");
        let mut meta = read_meta(&dir).unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();
        fs::write(t.path().join("outside.png"), "x").unwrap();
        for bad in ["missing.png", "notes.txt", "../../outside.png"] {
            meta.icon = Some(bad.into());
            write_meta(&dir, &meta).unwrap();
            assert_eq!(list_saves(&card)[0].icon, None, "{bad}");
        }
        meta.icon = Some(t.path().join("outside.png").display().to_string());
        write_meta(&dir, &meta).unwrap();
        assert_eq!(list_saves(&card)[0].icon, None);
    }

    #[test]
    fn internal_card_is_created_once() {
        let Some(t) = test_dir() else { return };
        let root = t.path().join("internal");
        internal_card(&root).unwrap();
        let first = read(&root.join("card.toml"));
        internal_card(&root).unwrap();
        assert_eq!(read(&root.join("card.toml")), first);
    }
}
