//! Running one game process and talking to it over the control socket (a game that speaks the
//! console protocol, `docs/console-protocol.md`) or, for a plain game, driving it with
//! signals.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use novadisc_protocol::{Command, Event, GameConfig, MAX_LINE, PROTOCOL};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

use crate::window::Watcher;
use crate::wine;
use crate::{Program, quit};

/// Time limits from the protocol doc.
pub mod timeouts {
    use std::time::Duration;
    /// The core must connect to the control socket within this long after starting.
    pub const CONNECT: Duration = Duration::from_secs(10);
    /// Contract: `paused` within 100 ms. Past this the frontend logs a violation.
    pub const PAUSE: Duration = Duration::from_millis(100);
    pub const PAUSE_VIOLATION: Duration = Duration::from_secs(1);
    /// After `quit`, the core must exit within this long, or it gets SIGTERM...
    pub const QUIT: Duration = Duration::from_secs(5);
    /// ...and SIGKILL this long after SIGTERM.
    pub const TERM: Duration = Duration::from_secs(2);
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub game_dir: PathBuf,
    pub save_dir: PathBuf,
    /// The folder the game may write, holding `save_dir` and the save dirs of its other card
    /// slots (see "Card slots" in the protocol doc). `None`: just `save_dir`.
    pub save_root: Option<PathBuf>,
    /// The core's cache dir (`--cache-dir`): rebuildable data, never synced to cards.
    pub cache_dir: Option<PathBuf>,
    pub config: GameConfig,
    /// Where the control socket and the config file are created (e.g. `$XDG_RUNTIME_DIR/zircon`).
    pub run_dir: PathBuf,
    /// Changes to the environment the core inherits: `Some` sets a variable, `None` removes it
    /// (e.g. a display of its own for the conformance test). Usually empty.
    pub env: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)>,
    /// A game without the SDK counts as ready when its first window maps (see `window`), not
    /// when it starts. The console sets it; without an X display it makes no difference.
    pub wait_for_window: bool,
    /// The game's id (`steam:413150`): the input service applies its controller layout while the
    /// session lives. `None` for a launch that is no game of the console's (tests, the CLI).
    pub game_id: Option<String>,
    /// Set by [`GameSession::launch`] from the input service: the game reads the real pads itself
    /// (no hiding environment). Callers leave it `false`.
    pub passthrough: bool,
}

/// Something that happened to a running core, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMsg {
    Event(Event),
    /// One line the core printed on stdout or stderr.
    Output(String),
    /// The control socket closed (EOF or error).
    SocketClosed,
    ProcessExited(ExitStatus),
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("can't prepare {path}: {source}")]
    Prepare {
        path: String,
        source: std::io::Error,
    },
    #[error("can't start {exec}: {source}")]
    Spawn {
        exec: String,
        source: std::io::Error,
    },
    #[error("the game didn't connect within {} s", timeouts::CONNECT.as_secs())]
    ConnectTimeout,
    #[error("the game exited before connecting ({0})")]
    ExitedBeforeConnect(ExitStatus),
    #[error("control socket: {0}")]
    Socket(std::io::Error),
    #[error("{0}")]
    Wine(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuitOutcome {
    /// The core sent `exited` and exited with status 0 in time.
    pub clean: bool,
    /// The signal the frontend had to send, if any ("SIGTERM" or "SIGKILL").
    pub signal: Option<&'static str>,
    pub status: Option<ExitStatus>,
}

pub struct GameSession {
    pid: i32,
    writer: Option<OwnedWriteHalf>,
    rx: mpsc::UnboundedReceiver<SessionMsg>,
    pending: VecDeque<SessionMsg>,
    status: Option<ExitStatus>,
    socket_closed: bool,
    got_exited: bool,
    config_path: PathBuf,
    /// Set for a game without the SDK: what's needed to start it again, and how to stop it.
    plain: Option<Plain>,
    /// Tells the input service which game runs, for as long as the session lives.
    _input: Option<zircon_input::client::Lease>,
}

/// A game without the SDK (`sdk = false`): no socket, the frontend answers for it.
struct Plain {
    program: Program,
    opts: LaunchOptions,
    /// `ZIRCON_SESSION` in the game's environment: how its processes are found, wherever they
    /// went (Wine's own processes leave the game's process group).
    tag: String,
}

static LAUNCH_COUNTER: AtomicU32 = AtomicU32::new(0);

pub(crate) fn prep_err(path: &Path) -> impl FnOnce(std::io::Error) -> LaunchError + '_ {
    move |source| LaunchError::Prepare {
        path: path.display().to_string(),
        source,
    }
}

impl GameSession {
    /// Starts the core and waits until it connects to the control socket. The caller then waits
    /// for `ready` with [`GameSession::next`].
    pub async fn launch(program: &Program, mut opts: LaunchOptions) -> Result<Self, LaunchError> {
        // The game runs with its own folder as the working dir, so every path it gets is absolute.
        for p in [&mut opts.game_dir, &mut opts.save_dir, &mut opts.run_dir]
            .into_iter()
            .chain(opts.cache_dir.as_mut())
        {
            let abs = std::path::absolute(&*p).map_err(prep_err(p))?;
            *p = abs;
        }
        if let Some(c) = &opts.cache_dir {
            std::fs::create_dir_all(c).map_err(prep_err(c))?;
        }
        std::fs::create_dir_all(&opts.run_dir).map_err(prep_err(&opts.run_dir))?;
        std::fs::create_dir_all(&opts.save_dir).map_err(prep_err(&opts.save_dir))?;
        let input = opts
            .game_id
            .as_deref()
            .and_then(zircon_input::client::begin_game);
        opts.passthrough = input.as_ref().is_some_and(|l| l.passthrough);
        if !program.protocol {
            return Self::launch_plain(program, opts, input);
        }
        sweep_stale(&opts.run_dir);
        let tag = format!(
            "{}-{}",
            std::process::id(),
            LAUNCH_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let socket_path = opts.run_dir.join(format!("game-{tag}.sock"));
        let config_path = opts.run_dir.join(format!("game-{tag}.toml"));
        let _ = std::fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path).map_err(prep_err(&socket_path))?;
        if let Err(e) = std::fs::write(&config_path, opts.config.to_toml()) {
            let _ = std::fs::remove_file(&socket_path);
            return Err(prep_err(&config_path)(e));
        }

        let mut cmd = base_command(&opts, &[], &Exec::linux(program, &opts.game_dir))?;
        cmd.arg("--game-dir")
            .arg(&opts.game_dir)
            .arg("--save-dir")
            .arg(&opts.save_dir)
            .args(
                opts.cache_dir
                    .iter()
                    .flat_map(|c| [std::ffi::OsStr::new("--cache-dir"), c.as_os_str()]),
            )
            .arg("--config")
            .arg(&config_path)
            .arg("--control")
            .arg(&socket_path)
            .env("NOVADISC_PROTOCOL", PROTOCOL.to_string());
        let (pid, tx, rx) = spawn(cmd, program, &opts, None).inspect_err(|_| {
            let _ = std::fs::remove_file(&socket_path);
            let _ = std::fs::remove_file(&config_path);
        })?;

        let mut session = GameSession {
            pid,
            writer: None,
            rx,
            pending: VecDeque::new(),
            status: None,
            socket_closed: false,
            got_exited: false,
            config_path,
            plain: None,
            _input: input,
        };

        let deadline = Instant::now() + timeouts::CONNECT;
        let accepted = loop {
            tokio::select! {
                r = listener.accept() => break r,
                msg = session.rx.recv() => match msg {
                    Some(SessionMsg::ProcessExited(status)) => {
                        session.status = Some(status);
                        let _ = std::fs::remove_file(&socket_path);
                        return Err(LaunchError::ExitedBeforeConnect(status));
                    }
                    Some(other) => session.pending.push_back(other),
                    None => {}
                },
                _ = tokio::time::sleep_until(deadline) => {
                    let _ = std::fs::remove_file(&socket_path);
                    session.signal(libc::SIGKILL);
                    return Err(LaunchError::ConnectTimeout);
                }
            }
        };
        // One connection per launch: the socket file isn't needed any more.
        let _ = std::fs::remove_file(&socket_path);
        drop(listener);
        let (stream, _) = accepted.map_err(LaunchError::Socket)?;
        let (read_half, write_half) = stream.into_split();
        session.writer = Some(write_half);
        tokio::spawn(read_events(read_half, tx));
        Ok(session)
    }

    /// Starts a plain game; it counts as ready at once (or when its window maps).
    fn launch_plain(
        program: &Program,
        opts: LaunchOptions,
        input: Option<zircon_input::client::Lease>,
    ) -> Result<Self, LaunchError> {
        let plain = Plain {
            program: program.clone(),
            tag: format!(
                "{}-{}",
                std::process::id(),
                LAUNCH_COUNTER.fetch_add(1, Ordering::Relaxed)
            ),
            opts,
        };
        let watcher = plain.opts.wait_for_window.then(Watcher::connect).flatten();
        let (pid, tx, rx) = spawn_plain(&plain)?;
        let mut session = GameSession {
            pid,
            writer: None,
            rx,
            pending: VecDeque::new(),
            status: None,
            socket_closed: true,
            got_exited: false,
            config_path: PathBuf::new(),
            plain: Some(plain),
            _input: input,
        };
        match watcher {
            Some(w) => w.run(pid, tx, ready),
            None => session.pending.push_back(ready()),
        }
        Ok(session)
    }

    /// How long the console waits for the first `ready`: the connect time for a core with the SDK;
    /// a game without it waits for its window (see `window`), and a little longer than that
    /// wait's own fallback.
    pub fn ready_timeout(&self) -> Duration {
        match &self.plain {
            Some(p) if p.opts.wait_for_window => crate::window::FALLBACK + Duration::from_secs(30),
            _ => timeouts::CONNECT,
        }
    }

    /// Whether this is a game without the SDK.
    pub fn is_plain(&self) -> bool {
        self.plain.is_some()
    }

    /// Once the process has exited: whether it ended on its own terms (it sent `exited`, or,
    /// without the SDK, exited with status 0) rather than crashing.
    pub fn ended_normally(&self) -> bool {
        self.got_exited || (self.plain.is_some() && self.status.is_some_and(|s| s.success()))
    }

    /// What a command means for a game without the SDK: signals, and the replies the game can't
    /// send itself.
    async fn send_plain(&mut self, cmd: Command) -> std::io::Result<()> {
        let stop = libc::SIGSTOP;
        match cmd {
            Command::Pause => {
                if !self.signal_game(libc::SIGSTOP) {
                    self.signal_tree(stop);
                }
                self.pending.push_back(SessionMsg::Event(Event::Paused));
                // Stopped, it writes nothing: a good moment to sync its saves.
                self.pending
                    .push_back(SessionMsg::Event(Event::Saved { files: Vec::new() }));
            }
            Command::Resume => {
                self.signal_game(libc::SIGCONT);
                self.signal_tree(libc::SIGCONT);
                self.pending.push_back(SessionMsg::Event(Event::Resumed));
            }
            Command::FlushSaves => self
                .pending
                .push_back(SessionMsg::Event(Event::Saved { files: Vec::new() })),
            Command::Quit => self.terminate(),
            Command::Reset => {
                // Quit it and start it again; keep what it printed meanwhile.
                let mut kept = Vec::new();
                self.quit(|m| kept.push(m.clone())).await;
                let plain = self.plain.as_ref().expect("plain game");
                let watcher = plain.opts.wait_for_window.then(Watcher::connect).flatten();
                let (pid, tx, rx) = spawn_plain(plain).map_err(std::io::Error::other)?;
                self.pid = pid;
                self.rx = rx;
                self.status = None;
                self.pending.extend(kept.into_iter().filter(|m| {
                    !matches!(m, SessionMsg::ProcessExited(_) | SessionMsg::SocketClosed)
                }));
                match watcher {
                    Some(w) => w.run(pid, tx, ready),
                    None => self.pending.push_back(ready()),
                }
            }
            Command::CardChosen { .. } | Command::Cards { .. } | Command::Device(_) => {}
        }
        Ok(())
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// The exit status, once the process has exited.
    pub fn status(&self) -> Option<ExitStatus> {
        self.status
    }

    pub async fn send(&mut self, cmd: Command) -> std::io::Result<()> {
        if self.plain.is_some() {
            return self.send_plain(cmd).await;
        }
        self.send_socket(cmd).await
    }

    async fn send_socket(&mut self, cmd: Command) -> std::io::Result<()> {
        match self.writer.as_mut() {
            Some(w) => w.write_all(cmd.to_line().as_bytes()).await,
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "control socket is closed",
            )),
        }
    }

    /// Closes the control socket without a `quit`, as a crashed frontend would. The core must
    /// then flush and exit on its own.
    pub fn close_control(&mut self) {
        self.writer = None;
    }

    /// The next thing that happened, or `None` once the process has exited and all its output
    /// and messages have been delivered.
    pub async fn next(&mut self) -> Option<SessionMsg> {
        let msg = match self.pending.pop_front() {
            Some(m) => m,
            None => self.rx.recv().await?,
        };
        match &msg {
            SessionMsg::ProcessExited(s) => {
                self.status = Some(*s);
                if let Some(p) = &self.plain
                    && p.program.windows
                {
                    wine::keep_registry(&p.opts);
                }
            }
            SessionMsg::SocketClosed => {
                self.socket_closed = true;
                self.writer = None;
            }
            SessionMsg::Event(Event::Exited) => self.got_exited = true,
            _ => {}
        }
        Some(msg)
    }

    /// [`next`](Self::next) with a deadline; `Err(_)` on timeout.
    pub async fn next_until(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<SessionMsg>, tokio::time::error::Elapsed> {
        timeout_at(deadline, self.next()).await
    }

    /// Sends `quit` and waits for the process to exit, escalating to SIGTERM after 5 s and SIGKILL
    /// 2 s later. Every message seen meanwhile is passed to `on_msg`.
    ///
    /// A game without the SDK is quit the way SteamOS does it (see `quit`): its windows are asked
    /// to close, then it gets SIGINT, SIGTERM and SIGKILL, each after a short wait.
    pub async fn quit(&mut self, mut on_msg: impl FnMut(&SessionMsg)) -> QuitOutcome {
        let plain = self.plain.is_some();
        if plain {
            self.signal_game(libc::SIGCONT);
            self.signal_tree(libc::SIGCONT);
        } else if self.status.is_none() {
            let _ = self.send_socket(Command::Quit).await;
        }
        let steps = if plain {
            quit::PLAIN_STEPS.to_vec()
        } else {
            quit::protocol_steps(timeouts::QUIT, timeouts::TERM).to_vec()
        };
        let mut escalation = quit::Escalation::new(&steps);
        // "Exited" means the whole process group is gone: the core can outlive its launcher.
        let signal = loop {
            let gone = self.status.is_some()
                && !self.group_alive()
                && (!plain || self.game_pids().is_empty());
            match escalation.poll(Instant::now().into_std(), gone) {
                quit::Poll::Done(sig) => break sig,
                quit::Poll::Wait => {
                    let tick = Instant::now() + Duration::from_millis(50);
                    match self.next_until(tick).await {
                        Ok(Some(m)) => on_msg(&m),
                        Ok(None) => tokio::time::sleep_until(tick).await,
                        Err(_) => {}
                    }
                }
                quit::Poll::Do(quit::Action::Wait) => {}
                quit::Poll::Do(quit::Action::CloseWindows) => {
                    let pids = self.game_pids();
                    if quit::close_windows(self.display().as_deref(), &pids) == 0 {
                        escalation.skip_wait();
                    }
                }
                quit::Poll::Do(quit::Action::Signal(_, sig)) => {
                    if !plain || sig == libc::SIGKILL || !self.signal_game(sig) {
                        self.signal(sig);
                    }
                    if plain && sig == libc::SIGKILL {
                        self.signal_game(sig);
                    }
                }
            }
        };
        if plain {
            self.end_wine().await;
        }
        // Deliver what's left (trailing output) without waiting long.
        let drain = Instant::now() + Duration::from_millis(200);
        while let Ok(Some(m)) = self.next_until(drain).await {
            on_msg(&m);
        }
        let clean = signal.is_none()
            && (plain || self.got_exited && self.status.is_some_and(|s| s.success()));
        QuitOutcome {
            clean,
            signal,
            status: self.status,
        }
    }

    /// The processes of a plain game, found by its `ZIRCON_SESSION` tag.
    fn game_pids(&self) -> Vec<i32> {
        self.plain
            .as_ref()
            .map(|p| pids_with_env("ZIRCON_SESSION", &p.tag))
            .unwrap_or_default()
    }

    /// The X display the game runs on: the launch's own `DISPLAY` if it sets one, else ours.
    fn display(&self) -> Option<String> {
        let p = self.plain.as_ref()?;
        p.opts
            .env
            .iter()
            .find(|(k, _)| k == "DISPLAY")
            .and_then(|(_, v)| v.as_ref())
            .map(|v| v.to_string_lossy().into_owned())
    }

    /// A plain game's quit: wake it if stopped, then `SIGTERM`.
    fn terminate(&self) {
        self.signal_game(libc::SIGCONT);
        self.signal_tree(libc::SIGCONT);
        // The game itself, so it can save and exit.
        if !self.signal_game(libc::SIGTERM) {
            self.signal(libc::SIGTERM);
        }
    }

    /// A Windows game, once it is gone: `wineserver -k` for its prefix saves the registry and
    /// ends whatever is left of the game's Wine processes.
    async fn end_wine(&self) {
        let Some(p) = self.plain.as_ref().filter(|p| p.program.windows) else {
            return;
        };
        if let Some(cache) = p.opts.cache_dir.clone() {
            let _ = tokio::task::spawn_blocking(move || wine::stop(&cache)).await;
        }
    }

    /// Signals every process of a plain game (found by its `ZIRCON_SESSION`); `false` when
    /// none was found.
    fn signal_game(&self, sig: i32) -> bool {
        let Some(p) = &self.plain else { return false };
        let mut any = false;
        // Twice: a process may have started a child between the scan and the signal.
        for _ in 0..2 {
            for pid in pids_with_env("ZIRCON_SESSION", &p.tag) {
                any = true;
                unsafe { libc::kill(pid, sig) };
            }
        }
        any
    }

    /// Signals the core's process group and every process descended from it. A game may start
    /// processes in a session of their own, out of reach of the group, so stopping a game that
    /// doesn't take part in the protocol means stopping each process.
    fn signal_tree(&self, sig: i32) {
        self.signal(sig);
        if self.pid <= 0 {
            return;
        }
        // Twice: a process may have started a child between the scan and the signal.
        for _ in 0..2 {
            for pid in descendants(self.pid) {
                unsafe { libc::kill(pid, sig) };
            }
        }
    }

    /// Whether any process of the core's group is still running.
    fn group_alive(&self) -> bool {
        self.pid > 0 && unsafe { libc::kill(-self.pid, 0) } == 0
    }

    /// Signals the core's whole process group.
    fn signal(&self, sig: i32) {
        if self.group_alive() {
            unsafe { libc::kill(-self.pid, sig) };
        }
    }
}

impl Drop for GameSession {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
        let _ = std::fs::remove_file(&self.config_path);
    }
}

/// Processes with `name=value` in their environment (those we may read: our own user's).
fn pids_with_env(name: &str, value: &str) -> Vec<i32> {
    let want = format!("{name}={value}");
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in entries.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        if pid == std::process::id() as i32 {
            continue;
        }
        if let Ok(env) = std::fs::read(e.path().join("environ"))
            && env.split(|&b| b == 0).any(|kv| kv == want.as_bytes())
        {
            out.push(pid);
        }
    }
    out
}

/// Every live process below `root` (its children, theirs, ...), parents first, from `/proc`.
fn descendants(root: i32) -> Vec<i32> {
    let mut parent_of = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for e in entries.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
                continue;
            };
            // /proc/<pid>/stat: "pid (comm) state ppid ...", and comm may hold spaces or ')'.
            let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
                continue;
            };
            let Some(ppid) = stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().nth(1))
                .and_then(|p| p.parse::<i32>().ok())
            else {
                continue;
            };
            parent_of.push((pid, ppid));
        }
    }
    let mut out = Vec::new();
    let mut frontier = vec![root];
    while let Some(p) = frontier.pop() {
        for &(pid, ppid) in &parent_of {
            if ppid == p && !out.contains(&pid) {
                out.push(pid);
                frontier.push(pid);
            }
        }
    }
    out
}

fn ready() -> SessionMsg {
    SessionMsg::Event(Event::Ready {
        protocol: PROTOCOL,
        sdk: None,
    })
}

/// The command that starts the core's `exec`. Arguments are the caller's. `game_env` is set for
/// the game itself.
fn base_command(
    opts: &LaunchOptions,
    game_env: &[(&str, PathBuf)],
    run: &Exec,
) -> Result<tokio::process::Command, LaunchError> {
    let exec = std::path::absolute(&run.program).map_err(prep_err(&run.program))?;
    let mut cmd = tokio::process::Command::new(&exec);
    cmd.envs(game_env.iter().map(|(k, v)| (k, v)));
    cmd.args(&run.args);
    // Games see the console's virtual pads and no real pad (see zircon-input), unless the
    // game's layout says it reads the real pads itself.
    for (k, v) in zircon_input::game_env(opts.passthrough) {
        cmd.env(k, v);
    }
    for k in &run.unset {
        cmd.env_remove(k);
    }
    for (k, v) in &opts.env {
        match v {
            Some(v) => cmd.env(k, v),
            None => cmd.env_remove(k),
        };
    }
    cmd.current_dir(&run.cwd);
    Ok(cmd)
}

/// What a launch starts: the program, its first arguments, its working dir (the program's own
/// folder), and variables removed from its environment.
pub(crate) struct Exec {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<std::ffi::OsString>,
    pub(crate) cwd: PathBuf,
    pub(crate) unset: Vec<&'static str>,
}

impl Exec {
    /// A Linux program in the game folder, started in its own folder.
    fn linux(program: &Program, game_dir: &Path) -> Self {
        let path = game_dir.join(&program.exec);
        Exec {
            cwd: path.parent().unwrap_or(game_dir).to_path_buf(),
            program: path,
            args: program.args.iter().map(Into::into).collect(),
            unset: Vec::new(),
        }
    }
}

/// Starts `cmd` in its own process group (so signals reach everything it starts), forwarding its
/// output and exit to a new channel. `wine_cache`: a Windows game, whose exit counts only once
/// Wine's processes in its prefix (cache dir) are gone and the server has saved the registry.
#[allow(clippy::type_complexity)]
fn spawn(
    mut cmd: tokio::process::Command,
    program: &Program,
    opts: &LaunchOptions,
    wine_end: Option<(PathBuf, String)>,
) -> Result<
    (
        i32,
        mpsc::UnboundedSender<SessionMsg>,
        mpsc::UnboundedReceiver<SessionMsg>,
    ),
    LaunchError,
> {
    let mut child = cmd
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| LaunchError::Spawn {
            exec: opts.game_dir.join(&program.exec).display().to_string(),
            source,
        })?;
    let pid = child.id().map(|p| p as i32).unwrap_or(-1);
    let (tx, rx) = mpsc::unbounded_channel();
    if let Some(out) = child.stdout.take() {
        tokio::spawn(forward_output(out, tx.clone()));
    }
    if let Some(err) = child.stderr.take() {
        tokio::spawn(forward_output(err, tx.clone()));
    }
    let wait_tx = tx.clone();
    tokio::spawn(async move {
        if let Ok(status) = child.wait().await {
            if let Some((cache, tag)) = wine_end {
                wine_finish(&cache, &tag).await;
            }
            let _ = wait_tx.send(SessionMsg::ProcessExited(status));
        }
    });
    Ok((pid, tx, rx))
}

/// A Windows game's `wine` process has exited: when the last of the game's other programs
/// (found by their `ZIRCON_SESSION`; Wine's own background processes don't count) is gone too,
/// `wineserver -k` makes the server save the registry at once instead of after its idle wait.
async fn wine_finish(cache: &Path, tag: &str) {
    while pids_with_env("ZIRCON_SESSION", tag)
        .into_iter()
        .any(wine::is_game_process)
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let cache = cache.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || wine::stop(&cache)).await;
}

/// Starts a game without the SDK: no arguments, the dirs in the environment, and the save dir as
/// its home.
#[allow(clippy::type_complexity)]
fn spawn_plain(
    p: &Plain,
) -> Result<
    (
        i32,
        mpsc::UnboundedSender<SessionMsg>,
        mpsc::UnboundedReceiver<SessionMsg>,
    ),
    LaunchError,
> {
    let save = &p.opts.save_dir;
    let mut env = vec![
        ("HOME", save.clone()),
        ("XDG_DATA_HOME", save.join(".local/share")),
        ("XDG_CONFIG_HOME", save.join(".config")),
        ("XDG_STATE_HOME", save.join(".local/state")),
    ];
    for (_, d) in &env[1..] {
        std::fs::create_dir_all(d).map_err(prep_err(d))?;
    }
    env.push(("ZIRCON_SESSION", PathBuf::from(&p.tag)));
    if let Some(c) = &p.opts.cache_dir {
        env.push(("XDG_CACHE_HOME", c.clone()));
    }
    let mut wine_end = None;
    let run = if p.program.windows {
        let run = wine::prepare(&p.program, &p.opts, &mut env)?;
        wine::apply_registry(&p.program, &p.opts, &env)?;
        wine_end = p.opts.cache_dir.clone().map(|c| (c, p.tag.clone()));
        run
    } else {
        Exec::linux(&p.program, &p.opts.game_dir)
    };
    let cmd = base_command(&p.opts, &env, &run)?;
    spawn(cmd, &p.program, &p.opts, wine_end)
}

/// Removes `game-<pid>-*` files left by frontends that died without cleaning up (SIGKILL).
fn sweep_stale(run_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(run_dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("game-"))
            .and_then(|n| n.split('-').next())
        else {
            continue;
        };
        let Ok(pid) = pid.parse::<i32>() else {
            continue;
        };
        let alive = unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if !alive {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

async fn forward_output(stream: impl AsyncRead + Unpin, tx: mpsc::UnboundedSender<SessionMsg>) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if tx.send(SessionMsg::Output(line)).is_err() {
            return;
        }
    }
}

async fn read_events(stream: impl AsyncRead + Unpin, tx: mpsc::UnboundedSender<SessionMsg>) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.len() > MAX_LINE + 1 {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        if let Some(ev) = Event::parse(text)
            && tx.send(SessionMsg::Event(ev)).is_err()
        {
            return;
        }
    }
    let _ = tx.send(SessionMsg::SocketClosed);
}
