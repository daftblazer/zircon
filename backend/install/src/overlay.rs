//! A writable FUSE overlay on a read-only game folder, for Windows games that write next to
//! their `.exe` (docs/disc-format.md, "Running from the medium or the cache").
//!
//! The lower layer is the folder the console would have given the game (a disc, a disc-cache
//! view, a finished cache); the upper layer is a folder in the save dir, so what the game changes
//! travels with the save. Reads of files only the lower layer has are served from the lower file
//! as they are (no copy); a file is copied up when it is opened for writing, truncated or has its
//! mode or times changed. A lower file or folder the game deletes is recorded as a line in a
//! plain text file (a save is plain files and folders on any card filesystem: no whiteout device files, no odd names).
//!
//! Folders are merged by name, the upper layer winning. A lower folder can't be renamed (`EXDEV`,
//! as kernel overlayfs without redirects); its files can.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::fd::{AsFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::{
    BackingId, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation,
    INodeNo, InitFlags, KernelConfig, LockOwner, MountOption, OpenAccMode, OpenFlags, Owner,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};

/// Reads come from many threads (a game streams from several), and a write may wait on a disk.
const THREADS: usize = 8;
/// Lower-only files never change under the overlay, so the kernel may keep what it learned.
const LOWER_TTL: Duration = Duration::from_secs(3600);
/// Upper files change through this mount only, but a short time keeps stale sizes out for sure.
const UPPER_TTL: Duration = Duration::from_secs(1);
/// What a copy-up temp file ends in (save syncs skip these).
const COPYUP_SUFFIX: &str = ".copyup.tmp";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Upper,
    Lower,
}

/// Names and paths are kept as `/`-separated relative strings (`""` is the root); a game's
/// file names are bytes, so non-UTF-8 ones go through lossy conversion only for the deleted list
/// (they can't be recorded there, and are refused).
type Rel = String;

fn join(parent: &str, name: &OsStr) -> Option<Rel> {
    let name = name.to_str()?;
    Some(if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    })
}

fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(p, _)| p)
}

struct State {
    /// Inode `n` is `paths[n - 1]`; `None` once its path is gone (renamed over, removed).
    paths: Vec<Option<Rel>>,
    by_path: HashMap<Rel, u64>,
    /// Lower files and folders the game removed (and folders it re-created: their lower
    /// contents stay hidden).
    deleted: BTreeSet<Rel>,
}

impl State {
    fn ino(&mut self, rel: &str) -> u64 {
        if let Some(&i) = self.by_path.get(rel) {
            return i;
        }
        self.paths.push(Some(rel.to_string()));
        let i = self.paths.len() as u64;
        self.by_path.insert(rel.to_string(), i);
        i
    }

    fn path(&self, ino: INodeNo) -> Option<Rel> {
        let i = u64::from(ino).checked_sub(1)?;
        self.paths.get(i as usize)?.clone()
    }

    /// Whether the lower layer's `rel` shows: neither it nor a folder above it is deleted.
    fn lower_visible(&self, rel: &str) -> bool {
        if self.deleted.is_empty() {
            return true;
        }
        let mut p = rel;
        loop {
            if self.deleted.contains(p) {
                return false;
            }
            if p.is_empty() {
                return true;
            }
            p = parent_of(p);
        }
    }

    /// `rel` moves to `to` (and a folder's inodes below it): its inode follows.
    fn moved(&mut self, from: &str, to: &str) {
        if let Some(old) = self.by_path.remove(to) {
            self.paths[old as usize - 1] = None;
        }
        let prefix = format!("{from}/");
        let affected: Vec<Rel> = self
            .by_path
            .keys()
            .filter(|k| *k == from || k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in affected {
            let i = self.by_path.remove(&k).unwrap();
            let new = format!("{to}{}", &k[from.len()..]);
            self.paths[i as usize - 1] = Some(new.clone());
            self.by_path.insert(new, i);
        }
    }

    /// `rel` is gone: its inode (and those below) answer `ENOENT` from now on.
    fn gone(&mut self, rel: &str) {
        let prefix = format!("{rel}/");
        let affected: Vec<Rel> = self
            .by_path
            .keys()
            .filter(|k| *k == rel || k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in affected {
            let i = self.by_path.remove(&k).unwrap();
            self.paths[i as usize - 1] = None;
        }
    }
}

/// An open file.
struct Handle {
    file: File,
    /// Keeps a kernel passthrough registration alive while the file is open.
    _backing: Option<BackingId>,
}

/// A directory listing taken at `opendir`.
struct DirHandle {
    entries: Vec<(u64, FileType, OsString)>,
}

struct OverlayFs {
    lower: PathBuf,
    upper: PathBuf,
    deleted_file: PathBuf,
    state: Mutex<State>,
    files: Mutex<HashMap<u64, Arc<Handle>>>,
    dirs: Mutex<HashMap<u64, Arc<DirHandle>>>,
    next_fh: AtomicU64,
    /// Kernel passthrough for reads of lower files, while it works (it needs a recent kernel and,
    /// on some, privileges).
    passthrough: AtomicBool,
    uid: u32,
    gid: u32,
}

fn errno(e: io::Error) -> Errno {
    Errno::from(e)
}

fn kind_of(t: std::fs::FileType) -> FileType {
    if t.is_dir() {
        FileType::Directory
    } else if t.is_symlink() {
        FileType::Symlink
    } else if t.is_fifo() {
        FileType::NamedPipe
    } else {
        FileType::RegularFile
    }
}

fn systime(secs: i64, nanos: i64) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::new(secs as u64, nanos as u32)
    } else {
        UNIX_EPOCH
    }
}

fn cstr(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

impl OverlayFs {
    fn upper_path(&self, rel: &str) -> PathBuf {
        if rel.is_empty() {
            self.upper.clone()
        } else {
            self.upper.join(rel)
        }
    }

    fn lower_path(&self, rel: &str) -> PathBuf {
        if rel.is_empty() {
            self.lower.clone()
        } else {
            self.lower.join(rel)
        }
    }

    fn path_in(&self, layer: Layer, rel: &str) -> PathBuf {
        match layer {
            Layer::Upper => self.upper_path(rel),
            Layer::Lower => self.lower_path(rel),
        }
    }

    /// Where `rel` lives now: the upper layer if it has it, else the lower one if it shows.
    fn locate(&self, st: &State, rel: &str) -> Option<(Layer, Metadata)> {
        if let Ok(m) = fs::symlink_metadata(self.upper_path(rel)) {
            return Some((Layer::Upper, m));
        }
        if st.lower_visible(rel)
            && let Ok(m) = fs::symlink_metadata(self.lower_path(rel))
        {
            return Some((Layer::Lower, m));
        }
        None
    }

    fn attr(&self, ino: u64, layer: Layer, m: &Metadata) -> FileAttr {
        let kind = kind_of(m.file_type());
        let mut perm = (m.mode() & 0o7777) as u16;
        if layer == Layer::Lower && kind != FileType::Symlink {
            // A disc has no write bit, but the overlay makes everything writable.
            perm |= 0o200;
        }
        FileAttr {
            ino: INodeNo(ino),
            size: m.size(),
            blocks: m.size().div_ceil(512),
            atime: systime(m.atime(), m.atime_nsec()),
            mtime: systime(m.mtime(), m.mtime_nsec()),
            ctime: systime(m.ctime(), m.ctime_nsec()),
            crtime: systime(m.ctime(), m.ctime_nsec()),
            kind,
            perm,
            nlink: if layer == Layer::Lower && kind == FileType::Directory {
                2
            } else {
                m.nlink() as u32
            },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn ttl(layer: Layer) -> Duration {
        match layer {
            Layer::Upper => UPPER_TTL,
            Layer::Lower => LOWER_TTL,
        }
    }

    /// The reply for `rel` (an entry or attributes), or the error to give.
    fn stat(&self, st: &mut State, rel: &str) -> Result<(FileAttr, Duration), Errno> {
        let (layer, m) = self.locate(st, rel).ok_or(Errno::ENOENT)?;
        let ino = st.ino(rel);
        Ok((self.attr(ino, layer, &m), Self::ttl(layer)))
    }

    /// Makes the upper layer's copy of every folder above `rel`.
    fn ensure_upper_parents(&self, rel: &str) -> io::Result<()> {
        let parent = parent_of(rel);
        if parent.is_empty() {
            return Ok(());
        }
        let p = self.upper_path(parent);
        if p.is_dir() {
            return Ok(());
        }
        let mut cur = String::new();
        for part in parent.split('/') {
            if !cur.is_empty() {
                cur.push('/');
            }
            cur.push_str(part);
            let d = self.upper_path(&cur);
            match fs::create_dir(&d) {
                Ok(()) => {
                    let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o755));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Copies a lower file (or folder, or link) up so it can change.
    fn copy_up(&self, st: &State, rel: &str) -> io::Result<()> {
        let up = self.upper_path(rel);
        if fs::symlink_metadata(&up).is_ok() {
            return Ok(());
        }
        if !st.lower_visible(rel) {
            return Err(io::ErrorKind::NotFound.into());
        }
        let low = self.lower_path(rel);
        let m = fs::symlink_metadata(&low)?;
        self.ensure_upper_parents(rel)?;
        let t = m.file_type();
        if t.is_dir() {
            fs::create_dir(&up)?;
            fs::set_permissions(&up, fs::Permissions::from_mode((m.mode() & 0o7777) | 0o200))?;
        } else if t.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&low)?, &up)?;
        } else {
            let tmp = PathBuf::from(format!("{}{COPYUP_SUFFIX}", up.display()));
            let result = (|| {
                let mut src = File::open(&low)?;
                let mut dst = File::create(&tmp)?;
                io::copy(&mut src, &mut dst)?;
                dst.set_permissions(fs::Permissions::from_mode((m.mode() & 0o7777) | 0o200))?;
                let times = fs::FileTimes::new()
                    .set_accessed(m.accessed()?)
                    .set_modified(m.modified()?);
                dst.set_times(times)
            })();
            if let Err(e) = result {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
            fs::rename(&tmp, &up)?;
        }
        Ok(())
    }

    /// Records the deleted list (through a `.tmp` file, which save syncs skip).
    fn save_deleted(&self, st: &State) {
        let mut text = String::new();
        for d in &st.deleted {
            text.push_str(d);
            text.push('\n');
        }
        let tmp = self.deleted_file.with_extension("deleted.tmp");
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(&tmp, &self.deleted_file);
        }
    }

    /// The lower layer has `rel` and the game removed it.
    fn hide_lower(&self, st: &mut State, rel: &str) {
        if st.lower_visible(rel) && fs::symlink_metadata(self.lower_path(rel)).is_ok() {
            st.deleted.insert(rel.to_string());
            self.save_deleted(st);
        }
    }

    /// The merged names of folder `rel`.
    fn list(&self, st: &State, rel: &str) -> io::Result<Vec<(OsString, FileType)>> {
        let mut out: Vec<(OsString, FileType)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut any = false;
        if let Ok(rd) = fs::read_dir(self.upper_path(rel)) {
            any = true;
            for e in rd.flatten() {
                let name = e.file_name();
                if name.to_string_lossy().ends_with(COPYUP_SUFFIX) {
                    continue;
                }
                if let Ok(t) = e.file_type() {
                    seen.insert(name.clone());
                    out.push((name, kind_of(t)));
                }
            }
        }
        if st.lower_visible(rel)
            && let Ok(rd) = fs::read_dir(self.lower_path(rel))
        {
            any = true;
            for e in rd.flatten() {
                let name = e.file_name();
                if seen.contains(&name) {
                    continue;
                }
                let Some(child) = join(rel, &name) else {
                    continue;
                };
                if !st.lower_visible(&child) {
                    continue;
                }
                if let Ok(t) = e.file_type() {
                    out.push((name, kind_of(t)));
                }
            }
        }
        if any {
            Ok(out)
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    fn new_fh(&self) -> u64 {
        self.next_fh.fetch_add(1, Ordering::Relaxed)
    }
}

impl Filesystem for OverlayFs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // Reads of lower files can go straight to the lower file in the kernel.
        let ok = config.add_capabilities(InitFlags::FUSE_PASSTHROUGH).is_ok()
            && config.set_max_stack_depth(2).is_ok();
        self.passthrough.store(ok, Ordering::Relaxed);
        // Big reads: a game streams its archives.
        let _ = config.set_max_readahead(1 << 20);
        let _ = config.set_max_background(64);
        let _ = config.set_congestion_threshold(48);
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.path(parent) else {
            return reply.error(Errno::ENOENT);
        };
        let Some(rel) = join(&p, name) else {
            return reply.error(Errno::ENOENT);
        };
        match self.stat(&mut st, &rel) {
            Ok((attr, ttl)) => reply.entry(&ttl, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let mut st = self.state.lock().unwrap();
        let Some(rel) = st.path(ino) else {
            return reply.error(Errno::ENOENT);
        };
        match self.stat(&mut st, &rel) {
            Ok((attr, ttl)) => reply.attr(&ttl, &attr),
            Err(e) => reply.error(e),
        }
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        _fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let mut st = self.state.lock().unwrap();
        let Some(rel) = st.path(ino) else {
            return reply.error(Errno::ENOENT);
        };
        if mode.is_none() && size.is_none() && atime.is_none() && mtime.is_none() {
            return match self.stat(&mut st, &rel) {
                Ok((attr, ttl)) => reply.attr(&ttl, &attr),
                Err(e) => reply.error(e),
            };
        }
        if self.locate(&st, &rel).is_none() {
            return reply.error(Errno::ENOENT);
        }
        if let Err(e) = self.copy_up(&st, &rel) {
            return reply.error(errno(e));
        }
        let up = self.upper_path(&rel);
        let result = (|| -> io::Result<()> {
            if let Some(mode) = mode {
                fs::set_permissions(&up, fs::Permissions::from_mode(mode & 0o7777))?;
            }
            if let Some(size) = size {
                fs::OpenOptions::new()
                    .write(true)
                    .open(&up)?
                    .set_len(size)?;
            }
            if atime.is_some() || mtime.is_some() {
                let conv = |t: Option<TimeOrNow>| match t {
                    Some(TimeOrNow::SpecificTime(t)) => {
                        let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
                        libc::timespec {
                            tv_sec: d.as_secs() as _,
                            tv_nsec: d.subsec_nanos() as _,
                        }
                    }
                    Some(TimeOrNow::Now) => libc::timespec {
                        tv_sec: 0,
                        tv_nsec: libc::UTIME_NOW,
                    },
                    None => libc::timespec {
                        tv_sec: 0,
                        tv_nsec: libc::UTIME_OMIT,
                    },
                };
                let times = [conv(atime), conv(mtime)];
                let c = cstr(&up)?;
                // SAFETY: valid C string and a two-element timespec array.
                let r = unsafe {
                    libc::utimensat(
                        libc::AT_FDCWD,
                        c.as_ptr(),
                        times.as_ptr(),
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                };
                if r != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            return reply.error(errno(e));
        }
        match self.stat(&mut st, &rel) {
            Ok((attr, ttl)) => reply.attr(&ttl, &attr),
            Err(e) => reply.error(e),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        let st = self.state.lock().unwrap();
        let Some(rel) = st.path(ino) else {
            return reply.error(Errno::ENOENT);
        };
        match self.locate(&st, &rel) {
            Some((layer, _)) => match fs::read_link(self.path_in(layer, &rel)) {
                Ok(t) => reply.data(t.as_os_str().as_bytes()),
                Err(e) => reply.error(errno(e)),
            },
            None => reply.error(Errno::ENOENT),
        }
    }

    fn mkdir(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        _owner: Owner,
        reply: ReplyEntry,
    ) {
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.path(parent) else {
            return reply.error(Errno::ENOENT);
        };
        let Some(rel) = join(&p, name) else {
            return reply.error(Errno::EINVAL);
        };
        if self.locate(&st, &rel).is_some() {
            return reply.error(Errno::EEXIST);
        }
        let result = self.ensure_upper_parents(&rel).and_then(|()| {
            let up = self.upper_path(&rel);
            fs::create_dir(&up)?;
            fs::set_permissions(&up, fs::Permissions::from_mode(mode & !umask & 0o7777))
        });
        // A folder deleted from the lower layer comes back empty: its deleted mark stays and
        // keeps the old contents hidden.
        match result
            .map_err(errno)
            .and_then(|()| self.stat(&mut st, &rel))
        {
            Ok((attr, ttl)) => reply.entry(&ttl, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.path(parent) else {
            return reply.error(Errno::ENOENT);
        };
        let Some(rel) = join(&p, name) else {
            return reply.error(Errno::EINVAL);
        };
        let Some((_, m)) = self.locate(&st, &rel) else {
            return reply.error(Errno::ENOENT);
        };
        if m.is_dir() {
            return reply.error(Errno::EISDIR);
        }
        if let Err(e) = fs::remove_file(self.upper_path(&rel))
            && e.kind() != io::ErrorKind::NotFound
        {
            return reply.error(errno(e));
        }
        self.hide_lower(&mut st, &rel);
        st.gone(&rel);
        reply.ok();
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.path(parent) else {
            return reply.error(Errno::ENOENT);
        };
        let Some(rel) = join(&p, name) else {
            return reply.error(Errno::EINVAL);
        };
        let Some((_, m)) = self.locate(&st, &rel) else {
            return reply.error(Errno::ENOENT);
        };
        if !m.is_dir() {
            return reply.error(Errno::ENOTDIR);
        }
        match self.list(&st, &rel) {
            Ok(l) if !l.is_empty() => return reply.error(Errno::ENOTEMPTY),
            _ => {}
        }
        if let Err(e) = fs::remove_dir(self.upper_path(&rel))
            && e.kind() != io::ErrorKind::NotFound
        {
            return reply.error(errno(e));
        }
        self.hide_lower(&mut st, &rel);
        st.gone(&rel);
        reply.ok();
    }

    fn symlink(
        &self,
        _req: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        _owner: Owner,
        reply: ReplyEntry,
    ) {
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.path(parent) else {
            return reply.error(Errno::ENOENT);
        };
        let Some(rel) = join(&p, link_name) else {
            return reply.error(Errno::EINVAL);
        };
        if self.locate(&st, &rel).is_some() {
            return reply.error(Errno::EEXIST);
        }
        let result = self
            .ensure_upper_parents(&rel)
            .and_then(|()| std::os::unix::fs::symlink(target, self.upper_path(&rel)));
        match result
            .map_err(errno)
            .and_then(|()| self.stat(&mut st, &rel))
        {
            Ok((attr, ttl)) => reply.entry(&ttl, &attr, Generation(0)),
            Err(e) => reply.error(e),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _owner: Option<Owner>,
        reply: ReplyEmpty,
    ) {
        if !flags.is_empty() {
            return reply.error(Errno::EINVAL);
        }
        let mut st = self.state.lock().unwrap();
        let (Some(pp), Some(np)) = (st.path(parent), st.path(newparent)) else {
            return reply.error(Errno::ENOENT);
        };
        let (Some(from), Some(to)) = (join(&pp, name), join(&np, newname)) else {
            return reply.error(Errno::EINVAL);
        };
        let Some((layer, m)) = self.locate(&st, &from) else {
            return reply.error(Errno::ENOENT);
        };
        let target = self.locate(&st, &to);
        if let Some((_, tm)) = &target {
            if m.is_dir() != tm.is_dir() {
                return reply.error(if tm.is_dir() {
                    Errno::EISDIR
                } else {
                    Errno::ENOTDIR
                });
            }
            if tm.is_dir() && self.list(&st, &to).is_ok_and(|l| !l.is_empty()) {
                return reply.error(Errno::ENOTEMPTY);
            }
        }
        let lower_has_from =
            st.lower_visible(&from) && fs::symlink_metadata(self.lower_path(&from)).is_ok();
        if m.is_dir() && lower_has_from {
            // Moving a lower folder would need redirects.
            return reply.error(Errno::EXDEV);
        }
        let result = (|| -> io::Result<()> {
            self.ensure_upper_parents(&to)?;
            if layer == Layer::Lower {
                self.copy_up(&st, &from)?;
            }
            fs::rename(self.upper_path(&from), self.upper_path(&to))
        })();
        if let Err(e) = result {
            return reply.error(errno(e));
        }
        if lower_has_from {
            st.deleted.insert(from.clone());
            self.save_deleted(&st);
        }
        st.moved(&from, &to);
        reply.ok();
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        let st = self.state.lock().unwrap();
        let Some(rel) = st.path(ino) else {
            return reply.error(Errno::ENOENT);
        };
        let Some((layer, m)) = self.locate(&st, &rel) else {
            return reply.error(Errno::ENOENT);
        };
        if m.is_dir() {
            return reply.error(Errno::EISDIR);
        }
        let writing = flags.acc_mode() != OpenAccMode::O_RDONLY || flags.0 & libc::O_TRUNC != 0;
        let mut layer = layer;
        if writing && layer == Layer::Lower {
            if let Err(e) = self.copy_up(&st, &rel) {
                return reply.error(errno(e));
            }
            layer = Layer::Upper;
        }
        let path = self.path_in(layer, &rel);
        drop(st);
        let c = match cstr(&path) {
            Ok(c) => c,
            Err(e) => return reply.error(errno(e)),
        };
        let open_flags =
            (flags.0 & !(libc::O_CREAT | libc::O_EXCL | libc::O_NOCTTY)) | libc::O_CLOEXEC;
        // SAFETY: a valid C string; the descriptor is owned by the File made from it.
        let fd = unsafe { libc::open(c.as_ptr(), open_flags) };
        if fd < 0 {
            return reply.error(errno(io::Error::last_os_error()));
        }
        // SAFETY: just opened, owned by nobody else.
        let file = unsafe { File::from_raw_fd(fd) };
        let fh = self.new_fh();
        let mut backing = None;
        let mut fopen = FopenFlags::empty();
        if layer == Layer::Lower {
            // Never changes: the kernel may keep its cache across opens.
            fopen |= FopenFlags::FOPEN_KEEP_CACHE;
            if self.passthrough.load(Ordering::Relaxed) {
                match reply.open_backing(file.as_fd()) {
                    Ok(b) => backing = Some(b),
                    Err(e) => {
                        let _ = &e;
                        self.passthrough.store(false, Ordering::Relaxed)
                    }
                }
            }
        }
        let handle = Arc::new(Handle {
            file,
            _backing: backing,
        });
        self.files.lock().unwrap().insert(fh, handle.clone());
        match &handle._backing {
            Some(b) => reply.opened_passthrough(FileHandle(fh), fopen, b),
            None => reply.opened(FileHandle(fh), fopen),
        }
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        flags: i32,
        _kill: bool,
        _owner: Owner,
        reply: ReplyCreate,
    ) {
        let mut st = self.state.lock().unwrap();
        let Some(p) = st.path(parent) else {
            return reply.error(Errno::ENOENT);
        };
        let Some(rel) = join(&p, name) else {
            return reply.error(Errno::EINVAL);
        };
        let existing = self.locate(&st, &rel);
        if existing.is_some() && flags & libc::O_EXCL != 0 {
            return reply.error(Errno::EEXIST);
        }
        if let Some((Layer::Lower, _)) = existing
            && let Err(e) = self.copy_up(&st, &rel)
        {
            return reply.error(errno(e));
        }
        if let Err(e) = self.ensure_upper_parents(&rel) {
            return reply.error(errno(e));
        }
        let c = match cstr(&self.upper_path(&rel)) {
            Ok(c) => c,
            Err(e) => return reply.error(errno(e)),
        };
        let open_flags = (flags & !libc::O_NOCTTY) | libc::O_CREAT | libc::O_CLOEXEC;
        // SAFETY: a valid C string.
        let fd = unsafe { libc::open(c.as_ptr(), open_flags, (mode & !umask) as libc::c_uint) };
        if fd < 0 {
            return reply.error(errno(io::Error::last_os_error()));
        }
        // SAFETY: just opened, owned by nobody else.
        let file = unsafe { File::from_raw_fd(fd) };
        let fh = self.new_fh();
        self.files.lock().unwrap().insert(
            fh,
            Arc::new(Handle {
                file,
                _backing: None,
            }),
        );
        match self.stat(&mut st, &rel) {
            Ok((attr, ttl)) => reply.created(
                &ttl,
                &attr,
                Generation(0),
                FileHandle(fh),
                FopenFlags::empty(),
            ),
            Err(e) => reply.error(e),
        }
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let Some(h) = self.files.lock().unwrap().get(&u64::from(fh)).cloned() else {
            return reply.error(Errno::EBADF);
        };
        thread_local! {
            static BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        BUF.with(|b| {
            let mut b = b.borrow_mut();
            b.resize(size as usize, 0);
            let mut got = 0;
            while got < b.len() {
                match h.file.read_at(&mut b[got..], offset + got as u64) {
                    Ok(0) => break,
                    Ok(n) => got += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return reply.error(errno(e)),
                }
            }
            reply.data(&b[..got]);
        });
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let Some(h) = self.files.lock().unwrap().get(&u64::from(fh)).cloned() else {
            return reply.error(Errno::EBADF);
        };
        match h.file.write_all_at(data, offset) {
            Ok(()) => reply.written(data.len() as u32),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _o: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.files.lock().unwrap().remove(&u64::from(fh));
        reply.ok();
    }

    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        datasync: bool,
        reply: ReplyEmpty,
    ) {
        let Some(h) = self.files.lock().unwrap().get(&u64::from(fh)).cloned() else {
            return reply.error(Errno::EBADF);
        };
        let r = if datasync {
            h.file.sync_data()
        } else {
            h.file.sync_all()
        };
        match r {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let mut st = self.state.lock().unwrap();
        let Some(rel) = st.path(ino) else {
            return reply.error(Errno::ENOENT);
        };
        let listing = match self.list(&st, &rel) {
            Ok(l) => l,
            Err(e) => return reply.error(errno(e)),
        };
        let parent = st.ino(parent_of(&rel));
        let mut entries = vec![
            (u64::from(ino), FileType::Directory, OsString::from(".")),
            (parent, FileType::Directory, OsString::from("..")),
        ];
        for (name, kind) in listing {
            if let Some(child) = join(&rel, &name) {
                entries.push((st.ino(&child), kind, name));
            }
        }
        drop(st);
        let fh = self.new_fh();
        self.dirs
            .lock()
            .unwrap()
            .insert(fh, Arc::new(DirHandle { entries }));
        reply.opened(FileHandle(fh), FopenFlags::empty());
    }

    fn readdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Some(d) = self.dirs.lock().unwrap().get(&u64::from(fh)).cloned() else {
            return reply.error(Errno::EBADF);
        };
        for (i, (ino, kind, name)) in d.entries.iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(*ino), (i + 1) as u64, *kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        self.dirs.lock().unwrap().remove(&u64::from(fh));
        reply.ok();
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        // The room the game's changes have: that of the upper layer's filesystem.
        let Ok(c) = cstr(&self.upper) else {
            return reply.error(Errno::EINVAL);
        };
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: valid C string and a statvfs to fill.
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return reply.error(errno(io::Error::last_os_error()));
        }
        reply.statfs(
            s.f_blocks as u64,
            s.f_bfree as u64,
            s.f_bavail as u64,
            s.f_files as u64,
            s.f_ffree as u64,
            s.f_bsize as u32,
            s.f_namemax as u32,
            s.f_frsize as u32,
        );
    }
}

/// A mounted overlay; dropping it unmounts it.
pub struct Overlay {
    _session: fuser::BackgroundSession,
}

impl Overlay {
    /// Mounts `lower` (read only) with the changes in `upper` (made if missing) at `mountpoint`, an
    /// empty folder. Deleted lower files are listed in `deleted_file`, one path per line.
    pub fn mount(
        lower: &Path,
        upper: &Path,
        deleted_file: &Path,
        mountpoint: &Path,
    ) -> io::Result<Overlay> {
        fs::create_dir_all(upper)?;
        let mut deleted = BTreeSet::new();
        if let Ok(mut f) = File::open(deleted_file) {
            let mut text = String::new();
            f.read_to_string(&mut text)?;
            deleted.extend(text.lines().filter(|l| !l.is_empty()).map(str::to_string));
        }
        // A copy-up the last session didn't finish.
        remove_copyup_leftovers(upper);
        let fs = OverlayFs {
            lower: lower.to_path_buf(),
            upper: upper.to_path_buf(),
            deleted_file: deleted_file.to_path_buf(),
            state: Mutex::new(State {
                paths: vec![Some(String::new())],
                by_path: HashMap::from([(String::new(), 1)]),
                deleted,
            }),
            files: Mutex::new(HashMap::new()),
            dirs: Mutex::new(HashMap::new()),
            next_fh: AtomicU64::new(1),
            passthrough: AtomicBool::new(false),
            // SAFETY: plain getters.
            uid: unsafe { libc::getuid() },
            gid: unsafe { libc::getgid() },
        };
        let mut cfg = Config::default();
        cfg.mount_options.extend([
            MountOption::FSName("zircon-game".into()),
            MountOption::DefaultPermissions,
        ]);
        cfg.n_threads = Some(THREADS);
        let session = fuser::spawn_mount(fs, mountpoint, &cfg)?;
        Ok(Overlay { _session: session })
    }
}

fn remove_copyup_leftovers(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => remove_copyup_leftovers(&p),
            Ok(_) if p.to_string_lossy().ends_with(COPYUP_SUFFIX) => {
                let _ = fs::remove_file(&p);
            }
            _ => {}
        }
    }
}
