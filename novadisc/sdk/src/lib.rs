//! Game side of the NovaDisc console protocol (`docs/console-protocol.md`).
//!
//! Rust games use the functions in this module; C and C++ games use the C ABI in [`ffi`]
//! (header `include/novadisc_core.h`). There is one global SDK state per process.

pub mod ffi;

use std::collections::{HashMap, VecDeque};
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub use novadisc_protocol::{
    CardInfo, CardPurpose, Command, Device, DeviceUpdate, Event, Mode, PROTOCOL, Power,
};
use novadisc_protocol::{MAX_LINE, path::is_safe_relative};

pub const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The launch arguments the frontend passes (see "Launch" in the protocol doc).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub game_dir: Option<PathBuf>,
    pub save_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub control: Option<PathBuf>,
}

impl Args {
    /// Picks the known arguments out of `args` (program name excluded), in `--name value`
    /// or `--name=value` form. Everything else is left for the game.
    pub fn parse<I: IntoIterator<Item = OsString>>(args: I) -> Args {
        let mut out = Args::default();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            let bytes = arg.as_bytes();
            let (name, inline) = match bytes.iter().position(|&b| b == b'=') {
                Some(eq) => (
                    &bytes[..eq],
                    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[eq + 1..]))),
                ),
                None => (bytes, None),
            };
            let slot = match name {
                b"--game-dir" => &mut out.game_dir,
                b"--save-dir" => &mut out.save_dir,
                b"--cache-dir" => &mut out.cache_dir,
                b"--config" => &mut out.config,
                b"--control" => &mut out.control,
                _ => continue,
            };
            *slot = match inline {
                Some(v) => Some(v),
                None => it.next().map(PathBuf::from),
            };
        }
        out
    }
}

/// The control connection. Commands are read in [`poll`] (not on a thread), so what hasn't been
/// handled yet can be handed on by [`reexec`].
struct Conn {
    stream: UnixStream,
    /// Bytes read that don't make a whole line yet.
    buf: Vec<u8>,
    /// Inside a line longer than the protocol allows: dropped up to its newline.
    skipping: bool,
    /// Whole commands not handed out yet.
    queue: VecDeque<Command>,
    /// EOF or a read error was seen (a `quit` is queued).
    closed: bool,
}

/// Environment variables [`reexec`] passes to the new program.
const ENV_FD: &str = "NOVADISC_CONTROL_FD";
const ENV_PENDING: &str = "NOVADISC_CONTROL_PENDING";
/// Session state the new program applies before the game sees anything: the slot save dirs, as
/// command lines.
const ENV_STATE: &str = "NOVADISC_CONTROL_STATE";

impl Conn {
    fn new(stream: UnixStream) -> Conn {
        Conn {
            stream,
            buf: Vec::new(),
            skipping: false,
            queue: VecDeque::new(),
            closed: false,
        }
    }

    /// Reads whatever the socket has, without blocking.
    fn fill(&mut self) {
        let mut chunk = [0u8; 8192];
        while !self.closed {
            let n = unsafe {
                libc::recv(
                    self.stream.as_raw_fd(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if n > 0 {
                self.feed(&chunk[..n as usize]);
                continue;
            }
            if n < 0 {
                match io::Error::last_os_error().kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return,
                    _ => {}
                }
            }
            // The player is gone: the game must flush and exit.
            self.closed = true;
            self.queue.push_back(Command::Quit);
        }
    }

    fn feed(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            if std::mem::take(&mut self.skipping) || line.len() > MAX_LINE + 1 {
                continue;
            }
            if let Some(cmd) = std::str::from_utf8(&line).ok().and_then(Command::parse) {
                self.queue.push_back(cmd);
            }
        }
        if self.buf.len() > MAX_LINE + 1 {
            self.buf.clear();
            self.skipping = true;
        }
    }

    /// Commands not handled yet plus a partial line, as bytes for the next program.
    fn pending(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self
            .queue
            .iter()
            .flat_map(|c| c.to_line().into_bytes())
            .collect();
        if !self.skipping {
            out.extend_from_slice(&self.buf);
        }
        out
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// The connection handed over by [`reexec`], if this program was started that way, and the
/// session state to apply.
fn inherited_conn() -> Option<(Conn, Vec<Command>)> {
    let fd: i32 = std::env::var(ENV_FD).ok()?.parse().ok()?;
    let pending = std::env::var(ENV_PENDING).unwrap_or_default();
    let state = std::env::var(ENV_STATE).unwrap_or_default();
    // SAFETY: called from init, before the game starts threads that read the environment.
    unsafe {
        std::env::remove_var(ENV_FD);
        std::env::remove_var(ENV_PENDING);
        std::env::remove_var(ENV_STATE);
    }
    let state: Vec<Command> = String::from_utf8_lossy(&unhex(&state))
        .lines()
        .filter_map(Command::parse)
        .collect();
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return None;
    }
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    // SAFETY: the fd was the control socket of the program that exec'd us, kept open for us.
    let mut conn = Conn::new(unsafe { UnixStream::from_raw_fd(fd) });
    conn.feed(&unhex(&pending));
    Some((conn, state))
}

struct Sdk {
    game_dir: PathBuf,
    save_dir: PathBuf,
    cache_dir: PathBuf,
    config_path: Option<PathBuf>,
    c_game_dir: CString,
    c_save_dir: CString,
    c_cache_dir: CString,
    c_config_path: CString,
    config: toml::Table,
    conn: Mutex<Option<Conn>>,
    written: Mutex<Vec<String>>,
    /// Save dirs of card slots 2 and up that have a card (from `card_chosen`).
    slot_dirs: Mutex<HashMap<u8, PathBuf>>,
    /// The last list the game was sent for its "which memory card?" question, and its slot.
    cards: Mutex<(u8, Vec<CardInfo>)>,
    device: Mutex<Device>,
    /// C strings handed out by the config getters; kept alive until exit.
    c_strings: Mutex<HashMap<String, CString>>,
}

static SDK: OnceLock<Sdk> = OnceLock::new();

fn sdk() -> Option<&'static Sdk> {
    SDK.get()
}

/// Starts the SDK: parses the launch arguments, connects to the control socket (unless
/// standalone) and reads the config. Calling it again after a success does nothing.
pub fn init<I: IntoIterator<Item = OsString>>(args: I) -> Result<(), String> {
    if SDK.get().is_some() {
        return Ok(());
    }
    let args = Args::parse(args);
    let game_dir = args.game_dir.unwrap_or_else(|| PathBuf::from("."));
    let save_dir = args.save_dir.unwrap_or_else(|| PathBuf::from("."));
    let cache_dir = args.cache_dir.unwrap_or_else(|| PathBuf::from("."));

    // After `reexec` the connection is inherited, never made a second time.
    let (inherited, state) = match inherited_conn() {
        Some((c, state)) => (Some(c), state),
        None => (None, Vec::new()),
    };
    let conn =
        match (inherited, &args.control) {
            (Some(c), _) => Some(c),
            (None, None) => None,
            (None, Some(path)) => Some(Conn::new(UnixStream::connect(path).map_err(|e| {
                format!("can't connect to control socket {}: {e}", path.display())
            })?)),
        };

    let config = match &args.config {
        None => toml::Table::new(),
        Some(path) => match fs::read_to_string(path) {
            Ok(text) => match text.parse::<toml::Table>() {
                Ok(t) => t,
                Err(e) => return Err(fail(conn, format!("config {}: {e}", path.display()))),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => toml::Table::new(),
            Err(e) => {
                return Err(fail(
                    conn,
                    format!("can't read config {}: {e}", path.display()),
                ));
            }
        },
    };

    let mut device = Device::default();
    if let Some(u) = config
        .get("device")
        .and_then(|v| v.clone().try_into::<DeviceUpdate>().ok())
    {
        device.apply(&u);
    }

    let cpath = |p: &Path| {
        CString::new(p.as_os_str().as_bytes()).map_err(|_| "path contains a NUL byte".to_string())
    };
    let sdk = Sdk {
        c_game_dir: cpath(&game_dir)?,
        c_save_dir: cpath(&save_dir)?,
        c_cache_dir: cpath(&cache_dir)?,
        c_config_path: cpath(args.config.as_deref().unwrap_or(Path::new("")))?,
        game_dir,
        save_dir,
        cache_dir,
        config_path: args.config,
        config,
        conn: Mutex::new(conn),
        written: Mutex::new(Vec::new()),
        slot_dirs: Mutex::new(HashMap::new()),
        cards: Mutex::new((1, Vec::new())),
        device: Mutex::new(device),
        c_strings: Mutex::new(HashMap::new()),
    };
    let _ = SDK.set(sdk);
    if let Some(s) = SDK.get() {
        for cmd in &state {
            note(s, cmd);
        }
    }
    install_term_handler();
    Ok(())
}

/// Reports a fatal init error over the socket (if connected) and returns the message.
fn fail(conn: Option<Conn>, message: String) -> String {
    if let Some(c) = conn {
        let _ = send_all(
            &c.stream,
            Event::Error {
                message: message.clone(),
                fatal: true,
            }
            .to_line()
            .as_bytes(),
        );
    }
    message
}

/// Writes all of `data` with MSG_NOSIGNAL: a gone frontend must not kill the game with SIGPIPE
/// (C programs keep the default SIGPIPE action, unlike Rust ones).
fn send_all(stream: &UnixStream, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        let n = unsafe {
            libc::send(
                stream.as_raw_fd(),
                data.as_ptr().cast(),
                data.len(),
                libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        data = &data[n as usize..];
    }
    Ok(())
}

/// True when connected to a frontend (false when standalone or before `init`).
pub fn connected() -> bool {
    sdk().is_some_and(|s| s.conn.lock().unwrap().is_some())
}

pub fn game_dir() -> Option<&'static Path> {
    sdk().map(|s| s.game_dir.as_path())
}

pub fn save_dir() -> Option<&'static Path> {
    sdk().map(|s| s.save_dir.as_path())
}

/// The cache dir: rebuildable data for this console and title (see "Launch" in the protocol
/// doc). Never synced to cards; may be emptied while the game isn't running.
pub fn cache_dir() -> Option<&'static Path> {
    sdk().map(|s| s.cache_dir.as_path())
}

pub fn config_path() -> Option<&'static Path> {
    sdk().and_then(|s| s.config_path.as_deref())
}

/// The next command from the frontend, if any. Never blocks.
pub fn poll() -> Option<Command> {
    if TERM_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Some(Command::Quit);
    }
    let s = sdk()?;
    let mut guard = s.conn.lock().unwrap();
    let conn = guard.as_mut()?;
    if conn.queue.is_empty() {
        conn.fill();
    }
    let cmd = conn.queue.pop_front()?;
    note(s, &cmd);
    Some(cmd)
}

/// Keeps the SDK's view of the session (slot save dirs, cards, device) up to date with a command.
fn note(s: &Sdk, cmd: &Command) {
    match cmd {
        Command::Cards { slot, cards } => *s.cards.lock().unwrap() = (*slot, cards.clone()),
        Command::Device(u) => s.device.lock().unwrap().apply(u),
        _ => {}
    }
    if let Command::CardChosen { slot, save_dir, .. } = cmd
        && *slot >= 2
    {
        let mut dirs = s.slot_dirs.lock().unwrap();
        match save_dir {
            Some(d) if Path::new(d).is_absolute() => {
                dirs.insert(*slot, PathBuf::from(d));
            }
            _ => {
                dirs.remove(slot);
            }
        }
    }
}

/// The session state a [`reexec`]ed program needs, as command lines (see `ENV_STATE`).
fn session_state(s: &Sdk) -> String {
    let mut out = Command::Device((*s.device.lock().unwrap()).into()).to_line();
    for (slot, dir) in s.slot_dirs.lock().unwrap().iter() {
        out.push_str(
            &Command::CardChosen {
                card: Some(String::new()),
                slot: *slot,
                save_dir: Some(dir.display().to_string()),
            }
            .to_line(),
        );
    }
    out
}

static TERM_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_term(_: libc::c_int) {
    TERM_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// SIGTERM and SIGHUP become a `quit` from [`poll`], so the game saves before exiting (the
/// frontend's quit escalation, or a launcher whose parent died, sends SIGTERM). Only
/// when the game hasn't installed its own handler.
fn install_term_handler() {
    for sig in [libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(sig, std::ptr::null(), &mut old) != 0
                || old.sa_sigaction != libc::SIG_DFL
            {
                continue;
            }
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_term as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = libc::SA_RESTART;
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

/// Sends an event to the frontend. A no-op when standalone; write errors are ignored (a gone
/// frontend shows up as a `quit` from [`poll`]).
pub fn send(event: &Event) {
    let Some(s) = sdk() else { return };
    let guard = s.conn.lock().unwrap();
    if let Some(conn) = guard.as_ref() {
        let _ = send_all(&conn.stream, event.to_line().as_bytes());
    }
}

pub fn ready() {
    send(&Event::Ready {
        protocol: PROTOCOL,
        sdk: Some(SDK_VERSION.into()),
    });
}

pub fn paused() {
    send(&Event::Paused);
}

pub fn resumed() {
    send(&Event::Resumed);
}

/// Reports that saves are complete on disk, listing the files written with [`save_file`]
/// since the last call.
pub fn saved() {
    let files = sdk()
        .map(|s| std::mem::take(&mut *s.written.lock().unwrap()))
        .unwrap_or_default();
    send(&Event::Saved { files });
}

/// Says that the game wants to load from or save to a memory card. With more than one place to
/// choose from, [`poll`] gives `Command::Cards`: ask the person with the game's own UI and answer
/// with [`pick_card`]. `Command::CardChosen` ends it either way; with one place it comes at once.
/// Keep running and polling meanwhile.
pub fn choose_card(purpose: CardPurpose) {
    choose_card_slot(1, purpose);
}

/// [`choose_card`] for one card slot of a game that uses several cards at once (slot 1 is the
/// save dir; see "Card slots" in the protocol doc).
pub fn choose_card_slot(slot: u8, purpose: CardPurpose) {
    send(&Event::ChooseCard {
        purpose,
        slot: slot.max(1),
    });
}

/// The places to offer, after a `Command::Cards`.
pub fn cards() -> Vec<CardInfo> {
    sdk()
        .map(|s| s.cards.lock().unwrap().1.clone())
        .unwrap_or_default()
}

/// The slot [`cards`] is for.
pub fn cards_slot() -> u8 {
    sdk().map_or(1, |s| s.cards.lock().unwrap().0)
}

/// Answers a `Command::Cards` with an index into [`cards`]; `None`: the person cancelled. False
/// when there is no such card (nothing is sent).
pub fn pick_card(index: Option<usize>) -> bool {
    let Some(s) = sdk() else { return false };
    let (slot, id) = {
        let c = s.cards.lock().unwrap();
        match index {
            None => (c.0, None),
            Some(i) => match c.1.get(i) {
                Some(card) => (c.0, Some(card.id.clone())),
                None => return false,
            },
        }
    };
    send(&Event::PickCard { slot, id });
    true
}

/// The device's state: from the config at start, then from each `Command::Device`.
pub fn device() -> Device {
    sdk().map(|s| *s.device.lock().unwrap()).unwrap_or_default()
}

/// A card slot's save dir: slot 1 is [`save_dir`]; slot 2 and up only while a card is chosen
/// for it.
pub fn slot_save_dir(slot: u8) -> Option<PathBuf> {
    let s = sdk()?;
    match slot {
        0 => None,
        1 => Some(s.save_dir.clone()),
        n => s.slot_dirs.lock().unwrap().get(&n).cloned(),
    }
}

pub fn error(message: &str, fatal: bool) {
    send(&Event::Error {
        message: message.into(),
        fatal,
    });
}

/// Sends `exited` and closes the socket. Call right before exiting.
pub fn exited() {
    let Some(s) = sdk() else { return };
    let mut guard = s.conn.lock().unwrap();
    if let Some(conn) = guard.take() {
        let _ = send_all(&conn.stream, Event::Exited.to_line().as_bytes());
        let _ = conn.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// Restarts the game in place: `exec`s this program again with `argv` (normally `main`'s, program
/// name first), keeping the control connection and any commands not handled yet (see "Restarting
/// in place" in the protocol doc). The new program calls `init` and sends `ready` as usual.
/// Returns only on failure.
pub fn reexec<S: AsRef<OsStr>>(argv: &[S]) -> io::Error {
    let args: Result<Vec<CString>, _> = argv
        .iter()
        .map(|a| CString::new(a.as_ref().as_bytes()))
        .collect();
    let Ok(args) = args else {
        return io::Error::new(
            io::ErrorKind::InvalidInput,
            "an argument contains a NUL byte",
        );
    };
    if args.is_empty() {
        return io::Error::new(io::ErrorKind::InvalidInput, "argv is empty");
    }
    let state = sdk().map(session_state).unwrap_or_default();
    // Held until exec: nothing else may read the socket meanwhile.
    let mut guard = sdk().map(|s| s.conn.lock().unwrap());
    if let Some(conn) = guard.as_mut().and_then(|g| g.as_mut()) {
        conn.fill();
        let mut pending = conn.pending();
        if TERM_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
            pending.extend_from_slice(Command::Quit.to_line().as_bytes());
        }
        let fd = conn.stream.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
            // SAFETY: the process image is replaced right after.
            std::env::set_var(ENV_FD, fd.to_string());
            std::env::set_var(ENV_PENDING, hex(&pending));
            std::env::set_var(ENV_STATE, hex(state.as_bytes()));
        }
    }
    let mut ptrs: Vec<*const std::ffi::c_char> = args.iter().map(|a| a.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    unsafe { libc::execv(c"/proc/self/exe".as_ptr(), ptrs.as_ptr()) };
    let err = io::Error::last_os_error();
    unsafe {
        std::env::remove_var(ENV_FD);
        std::env::remove_var(ENV_PENDING);
        std::env::remove_var(ENV_STATE);
    }
    err
}

/// Writes `data` to `rel` inside the save dir atomically (temp file, fsync, rename), creating
/// folders as needed. `rel` must be a relative path that stays inside the save dir.
pub fn save_file(rel: &str, data: &[u8]) -> io::Result<()> {
    slot_save_file(1, rel, data)
}

/// [`save_file`] into a card slot's save dir (see [`slot_save_dir`]). Files of slot 1 are listed
/// in the next `saved`.
pub fn slot_save_file(slot: u8, rel: &str, data: &[u8]) -> io::Result<()> {
    let s = sdk().ok_or_else(|| io::Error::other("nd_init has not been called"))?;
    if !is_safe_relative(rel) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("\"{rel}\" is not a path inside the save dir"),
        ));
    }
    let dir = slot_save_dir(slot)
        .ok_or_else(|| io::Error::other(format!("card slot {slot} has no card")))?;
    write_atomic(&dir.join(rel), data)?;
    if slot != 1 {
        return Ok(());
    }
    let mut written = s.written.lock().unwrap();
    let rel = rel.trim_start_matches("./").to_string();
    if !written.contains(&rel) {
        written.push(rel);
    }
    Ok(())
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp_name = path
        .file_name()
        .ok_or_else(|| io::Error::other("no file name"))?
        .to_os_string();
    tmp_name.push(".tmp");
    let tmp = dir.join(tmp_name);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    // Make the rename itself durable.
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Looks up a dotted key ("display.fullscreen") in the config.
pub fn config_value(key: &str) -> Option<&'static toml::Value> {
    let s = sdk()?;
    let mut parts = key.split('.');
    let mut v = s.config.get(parts.next()?)?;
    for p in parts {
        v = v.as_table()?.get(p)?;
    }
    Some(v)
}

pub fn config_bool(key: &str, default: bool) -> bool {
    config_value(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}

pub fn config_int(key: &str, default: i64) -> i64 {
    config_value(key)
        .and_then(|v| v.as_integer())
        .unwrap_or(default)
}

pub fn config_str(key: &str) -> Option<&'static str> {
    config_value(key).and_then(|v| v.as_str())
}

/// A stable C string for `value`, cached under `cache_key` for the life of the process.
fn cached_cstring(cache_key: String, value: &str) -> Option<*const std::ffi::c_char> {
    let s = sdk()?;
    let mut cache = s.c_strings.lock().unwrap();
    let c = match cache.get(&cache_key) {
        Some(c) => c,
        None => cache.entry(cache_key).or_insert(CString::new(value).ok()?),
    };
    // The CString's heap buffer doesn't move when the map rehashes.
    Some(c.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_args_in_both_forms() {
        let a = Args::parse(os(&[
            "--game-dir",
            "/g",
            "--fullscreen",
            "--save-dir=/s",
            "--cache-dir",
            "/k",
            "--config",
            "/c.toml",
            "--control=/x.sock",
        ]));
        assert_eq!(a.game_dir.as_deref(), Some(Path::new("/g")));
        assert_eq!(a.save_dir.as_deref(), Some(Path::new("/s")));
        assert_eq!(a.cache_dir.as_deref(), Some(Path::new("/k")));
        assert_eq!(a.config.as_deref(), Some(Path::new("/c.toml")));
        assert_eq!(a.control.as_deref(), Some(Path::new("/x.sock")));
        assert_eq!(Args::parse(os(&["--game-dir"])).game_dir, None);
    }

    #[test]
    fn conn_splits_lines_and_hands_on_the_rest() {
        let (a, _b) = UnixStream::pair().unwrap();
        let mut c = Conn::new(a);
        c.feed(b"{\"cmd\":\"pause\"}\n{\"cmd\":\"res");
        assert_eq!(c.queue.pop_front(), Some(Command::Pause));
        c.feed(b"ume\"}\nnot json\n{\"cmd\":\"reset\"}\n{\"cmd\"");
        assert_eq!(c.queue.pop_front(), Some(Command::Resume));
        let pending = c.pending();
        assert_eq!(pending, b"{\"cmd\":\"reset\"}\n{\"cmd\"".to_vec());
        assert_eq!(unhex(&hex(&pending)), pending);
        // An over-long line is dropped up to its newline, and what follows still parses.
        let mut c = Conn::new(UnixStream::pair().unwrap().0);
        c.feed(&vec![b'x'; MAX_LINE + 10]);
        c.feed(b"tail\n{\"cmd\":\"quit\"}\n");
        assert_eq!(c.queue.pop_front(), Some(Command::Quit));
        assert!(c.queue.is_empty());
    }

    #[test]
    fn conn_reports_a_gone_frontend_as_quit() {
        let (a, b) = UnixStream::pair().unwrap();
        let mut c = Conn::new(a);
        (&b).write_all(b"{\"cmd\":\"pause\"}\n").unwrap();
        drop(b);
        c.fill();
        assert_eq!(
            c.queue.drain(..).collect::<Vec<_>>(),
            vec![Command::Pause, Command::Quit]
        );
    }

    #[test]
    fn atomic_write_replaces_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a/b/save.bin");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert!(!dir.path().join("a/b/save.bin.tmp").exists());
    }
}
