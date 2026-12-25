//! `zircon`: developer CLI. Drives a game directly (`game run`), inspects media (`media`), and
//! runs the console in text mode (`play`).

mod debug;
mod install;
mod play;
mod script;
mod system;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use novadisc_protocol::{Command, Event, GameConfig};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::Instant;
use zircon_launch::{GameSession, LaunchOptions, Program, SessionMsg, timeouts};

use script::Step;

#[derive(Parser)]
#[command(name = "zircon", version, about = "Zircon developer CLI")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a game program directly and control it
    #[command(subcommand)]
    Game(GameCmd),
    /// Discs and memory cards
    #[command(subcommand)]
    Media(MediaCmd),
    /// Run the console in text mode: insert a disc and it plays
    ///
    /// Commands on stdin: menu (pause), resume, reset, quit (to the insert screen),
    /// internal (save to internal memory after pulling the card), exit.
    Play(play::PlayArgs),
    /// The appliance's system updates (root helpers)
    #[command(subcommand)]
    System(system::SystemCmd),
    /// Remote debugging over SSH (root helper)
    #[command(subcommand)]
    Debug(debug::DebugCmd),
    /// Install Zircon to an internal drive (root helper of the installer stick)
    InstallSystem(install::InstallArgs),
}

#[derive(Subcommand)]
enum MediaCmd {
    /// Print discs and memory cards as they are inserted and removed
    Watch {
        /// Watch subfolders of this folder instead of real drives
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Check a disc or memory card at a filesystem root: what it is, and what would run
    Check { root: PathBuf },
}

#[derive(Subcommand)]
enum GameCmd {
    /// Launch a game program and control it
    ///
    /// Without --script, type commands on stdin: pause, resume, reset, flush_saves, quit,
    /// close (drop the control socket, as if the console crashed), wait <secs>,
    /// expect <event> [<n>ms|<n>s], device <state> (what a handheld or console tells the game:
    /// mains, fast, slow or battery; docked; console; WxH@Hz; full or saver).
    Run {
        /// The game folder (`game/` of a disc)
        game_dir: PathBuf,
        /// The program, relative to the game folder
        exec: String,
        #[arg(long)]
        save_dir: PathBuf,
        /// The game speaks the console protocol (`protocol = 0` in its launch entry)
        #[arg(long)]
        protocol: bool,
        /// A Windows program (run in Zircon's Wine: ZIRCON_WINE and ZIRCON_WINE_PREFIX)
        #[arg(long)]
        windows: bool,
        /// The game's cache dir (default: $XDG_CACHE_HOME/zircon/cli)
        #[arg(long)]
        cache_dir: Option<PathBuf>,
        /// Run the game in a window instead of fullscreen
        #[arg(long)]
        windowed: bool,
        /// Window or render size, e.g. 1280x720 (default: native)
        #[arg(long, value_parser = parse_size)]
        size: Option<(u32, u32)>,
        /// Steps separated by ';' or newlines; the run fails if an `expect` fails
        #[arg(long)]
        script: Option<String>,
        /// Where the control socket and config file go (default: $XDG_RUNTIME_DIR/zircon)
        #[arg(long)]
        run_dir: Option<PathBuf>,
        /// Don't print the game's own output
        #[arg(long)]
        quiet_game: bool,
        /// Tell the input service this game runs (its controller layout applies)
        #[arg(long)]
        game_id: Option<String>,
    },
}

pub(crate) fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
    Ok((
        w.parse().map_err(|_| "bad width")?,
        h.parse().map_err(|_| "bad height")?,
    ))
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

async fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Media(MediaCmd::Watch { dir }) => play::watch(dir).await,
        Cmd::Media(MediaCmd::Check { root }) => play::check_medium(&root),
        Cmd::Play(args) => play::play(args).await,
        Cmd::System(cmd) => tokio::task::spawn_blocking(move || system::run(cmd)).await?,
        Cmd::Debug(cmd) => tokio::task::spawn_blocking(move || debug::run(cmd)).await?,
        Cmd::InstallSystem(a) => tokio::task::spawn_blocking(move || install::run(a)).await?,
        Cmd::Game(GameCmd::Run {
            game_dir,
            exec,
            save_dir,
            protocol,
            windows,
            cache_dir,
            windowed,
            size,
            script,
            run_dir,
            quiet_game,
            game_id,
        }) => {
            run_game(RunGame {
                game_dir,
                program: Program {
                    exec,
                    windows,
                    protocol: protocol && !windows,
                    args: Vec::new(),
                    registry: None,
                },
                save_dir,
                cache_dir,
                windowed,
                size,
                script,
                run_dir,
                quiet_game,
                game_id,
                env: Vec::new(),
            })
            .await
        }
    }
}

/// What `game run` needs.
pub(crate) struct RunGame {
    pub game_dir: PathBuf,
    pub program: Program,
    pub save_dir: PathBuf,
    pub cache_dir: Option<PathBuf>,
    pub windowed: bool,
    pub size: Option<(u32, u32)>,
    pub script: Option<String>,
    pub run_dir: Option<PathBuf>,
    pub quiet_game: bool,
    pub game_id: Option<String>,
    /// Changes to the game's environment (see `LaunchOptions::env`).
    pub env: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)>,
}

/// Launches a program on a game dir and runs a script on it (or takes commands from stdin).
pub(crate) async fn run_game(o: RunGame) -> Result<bool> {
    let RunGame {
        game_dir,
        program,
        save_dir,
        cache_dir,
        windowed,
        size,
        script,
        run_dir,
        quiet_game,
        game_id,
        env,
    } = o;
    let exe = game_dir.join(&program.exec);
    if !exe.is_file() {
        bail!("{} is missing in {}", program.exec, game_dir.display());
    }
    let mut config = GameConfig::default();
    config.display.fullscreen = !windowed;
    if let Some((w, h)) = size {
        config.display.width = w;
        config.display.height = h;
    }
    let steps = match &script {
        Some(s) => Some(script::parse(s)?),
        None => None,
    };
    let opts = LaunchOptions {
        game_dir,
        save_dir,
        save_root: None,
        cache_dir: Some(cache_dir.unwrap_or_else(|| zircon_launch::dirs::cache_dir().join("cli"))),
        config,
        run_dir: run_dir.unwrap_or_else(default_run_dir),
        env,
        wait_for_window: false,
        game_id,
        passthrough: false,
    };
    let mut driver = Driver::new(quiet_game);
    driver.say(&format!("launching {}", exe.display()));
    let mut session = GameSession::launch(&program, opts).await?;
    if session.is_plain() {
        driver.say(&format!(
            "started without the protocol (pid {}): the console answers for it",
            session.pid()
        ));
    } else {
        driver.say(&format!("game connected (pid {})", session.pid()));
    }
    match steps {
        Some(steps) => driver.run_script(&mut session, steps).await,
        None => driver.interactive(&mut session).await,
    }
}

pub(crate) fn default_run_dir() -> PathBuf {
    zircon_launch::dirs::run_dir()
}

/// Prints the session as it happens and keeps the bookkeeping for `expect`.
struct Driver {
    start: Instant,
    quiet_game: bool,
    last_cmd: Option<(Command, Instant)>,
    ok: bool,
    exited: bool,
}

impl Driver {
    fn new(quiet_game: bool) -> Self {
        Driver {
            start: Instant::now(),
            quiet_game,
            last_cmd: None,
            ok: true,
            exited: false,
        }
    }

    fn stamp(&self) -> String {
        format!("[{:8.3}s]", self.start.elapsed().as_secs_f64())
    }

    fn say(&self, s: &str) {
        println!("{} {s}", self.stamp());
    }

    fn fail(&mut self, s: &str) {
        println!("{} FAIL: {s}", self.stamp());
        self.ok = false;
    }

    async fn send(&mut self, session: &mut GameSession, cmd: Command) {
        self.say(&format!("-> {}", cmd.name()));
        self.last_cmd = Some((cmd.clone(), Instant::now()));
        if let Err(e) = session.send(cmd.clone()).await {
            self.fail(&format!("sending {}: {e}", cmd.name()));
        }
    }

    /// Prints one message; checks reply latency against the protocol limits.
    fn show(&mut self, msg: &SessionMsg) {
        match msg {
            SessionMsg::Output(line) => {
                if !self.quiet_game {
                    println!("{} game | {line}", self.stamp());
                }
            }
            SessionMsg::Event(ev) => {
                let mut text = format!("<- {}", describe(ev));
                if let Some((cmd, at)) = self.last_cmd.clone() {
                    let ms = at.elapsed().as_secs_f64() * 1000.0;
                    if replies_to(ev, &cmd) {
                        text.push_str(&format!("  ({ms:.1} ms after {})", cmd.name()));
                        if cmd == Command::Pause && at.elapsed() > timeouts::PAUSE {
                            self.say(&text);
                            self.fail(&format!(
                                "paused took {ms:.1} ms (limit {} ms)",
                                timeouts::PAUSE.as_millis()
                            ));
                            return;
                        }
                    }
                }
                if matches!(ev, Event::Exited) {
                    self.exited = true;
                }
                if let Event::Error { fatal: true, .. } = ev {
                    self.ok = false;
                }
                self.say(&text);
            }
            SessionMsg::SocketClosed => self.say("control socket closed"),
            SessionMsg::ProcessExited(status) => {
                self.say(&format!("game process exited ({status})"))
            }
        }
    }

    /// Waits for `name`, showing everything on the way. False on timeout or if the game died.
    async fn expect(&mut self, session: &mut GameSession, name: &str, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            match session.next_until(deadline).await {
                Ok(Some(msg)) => {
                    self.show(&msg);
                    self.answer_card(session, &msg).await;
                    match &msg {
                        SessionMsg::Event(ev) if ev.name() == name => return true,
                        SessionMsg::ProcessExited(_) if name != "exit" => {
                            self.fail(&format!("game exited while waiting for {name}"));
                            return false;
                        }
                        SessionMsg::ProcessExited(_) => return true,
                        _ => {}
                    }
                }
                Ok(None) => {
                    self.fail(&format!("game is gone; {name} never came"));
                    return false;
                }
                Err(_) => {
                    self.fail(&format!("no {name} within {} ms", within.as_millis()));
                    return false;
                }
            }
        }
    }

    /// Shows whatever arrives for `d`.
    async fn pump(&mut self, session: &mut GameSession, d: Duration) {
        let deadline = Instant::now() + d;
        while let Ok(Some(msg)) = session.next_until(deadline).await {
            self.show(&msg);
            self.answer_card(session, &msg).await;
        }
    }

    /// There are no cards when driving a game directly: answer slot 1 with a pretend card (the
    /// save dir) and leave other card slots empty.
    async fn answer_card(&mut self, session: &mut GameSession, msg: &SessionMsg) {
        if let SessionMsg::Event(Event::ChooseCard { slot, .. }) = msg {
            let card = (*slot == 1).then(|| "CLI card".to_string());
            self.send(
                session,
                Command::CardChosen {
                    card,
                    slot: *slot,
                    save_dir: None,
                },
            )
            .await;
        }
    }

    async fn quit(&mut self, session: &mut GameSession) {
        self.say("-> quit");
        self.last_cmd = Some((Command::Quit, Instant::now()));
        let mut seen = Vec::new();
        let outcome = session.quit(|m| seen.push(m.clone())).await;
        for m in &seen {
            self.show(m);
        }
        if !session.is_plain()
            && !seen
                .iter()
                .any(|m| matches!(m, SessionMsg::Event(Event::Saved { .. })))
        {
            self.fail("game quit without sending saved");
        }
        match (outcome.clean, outcome.signal) {
            (true, _) => self.say("game quit cleanly"),
            (false, Some(sig)) => self.fail(&format!("game didn't exit in time; sent {sig}")),
            (false, None) => self.fail(&format!("game exit wasn't clean ({:?})", outcome.status)),
        }
        self.exited = true;
    }

    async fn step(&mut self, session: &mut GameSession, step: Step) -> bool {
        match step {
            Step::Wait(d) => self.pump(session, d).await,
            Step::Send(Command::Quit) => self.quit(session).await,
            Step::Send(cmd) => self.send(session, cmd).await,
            Step::Expect(name, within) => {
                self.expect(session, &name, within).await;
            }
            Step::Close => {
                self.say("closing the control socket (simulated frontend crash)");
                session.close_control();
                if self.expect(session, "exit", timeouts::QUIT).await {
                    self.exited = true;
                }
            }
        }
        self.ok
    }

    async fn run_script(&mut self, session: &mut GameSession, steps: Vec<Step>) -> Result<bool> {
        if !self.expect(session, "ready", timeouts::CONNECT).await {
            self.quit(session).await;
            return Ok(false);
        }
        for step in steps {
            if !self.step(session, step).await || self.exited {
                break;
            }
        }
        if !self.exited {
            self.quit(session).await;
        }
        self.say(if self.ok { "PASS" } else { "FAILED" });
        Ok(self.ok)
    }

    async fn interactive(&mut self, session: &mut GameSession) -> Result<bool> {
        self.say("commands: pause resume reset flush_saves quit close | wait <s> | expect <event> [<n>ms] | device <mains|fast|slow|battery> [docked] [console] [WxH@Hz] [full|saver]");
        let mut stdin = BufReader::new(tokio::io::stdin()).lines();
        loop {
            tokio::select! {
                line = stdin.next_line() => {
                    let Some(line) = line? else {
                        self.quit(session).await;
                        break;
                    };
                    match script::parse(&line) {
                        Ok(steps) => for step in steps {
                            self.step(session, step).await;
                        },
                        Err(e) => self.say(&format!("? {e}")),
                    }
                    if self.exited { break; }
                }
                msg = session.next() => match msg {
                    Some(msg) => {
                        self.show(&msg);
                        self.answer_card(session, &msg).await;
                        if let SessionMsg::ProcessExited(_) = msg {
                            self.pump(session, Duration::from_millis(200)).await;
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
        Ok(self.ok)
    }
}

fn replies_to(ev: &Event, cmd: &Command) -> bool {
    matches!(
        (ev, cmd),
        (Event::Paused, Command::Pause)
            | (Event::Resumed, Command::Resume)
            | (Event::Ready { .. }, Command::Reset)
            | (Event::Saved { .. }, Command::FlushSaves | Command::Quit)
            | (Event::Exited, Command::Quit)
    )
}

fn describe(ev: &Event) -> String {
    match ev {
        Event::Ready { protocol, sdk } => {
            format!(
                "ready (protocol {protocol}{})",
                sdk.as_ref()
                    .map(|s| format!(", sdk {s}"))
                    .unwrap_or_default()
            )
        }
        Event::Saved { files } if !files.is_empty() => format!("saved [{}]", files.join(", ")),
        Event::Error { message, fatal } => {
            format!("error{}: {message}", if *fatal { " (fatal)" } else { "" })
        }
        other => other.name().to_string(),
    }
}
