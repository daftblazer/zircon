//! The one game: found on the card, started in gamescope, its saves on their own partition.
//!
//! The partition zircon-game holds the game's files and `zircon-game.txt`: its id on the first line, the program to start
//! (from the partition's top folder) on the second. zircon-saves holds one folder per game id, and what gamescope keeps.
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::sound::RUNTIME_DIR;

pub const GAME_LABEL: &str = "zircon-game";
pub const SAVES_LABEL: &str = "zircon-saves";
pub const GAME_DIR: &str = "/game";
pub const SAVES_DIR: &str = "/saves";
/// A game that is asked to end gets this long to save.
const TO_END: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Clone)]
pub struct Game {
    id: String,
    program: PathBuf,
}

/// Both lines are checked: the id becomes a folder's name, and the program must lie inside the partition.
fn parse(text: &str) -> Result<Game, String> {
    let mut lines = text.lines().map(str::trim);
    let id: String = lines.next().unwrap_or("").chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    if id.trim_matches('.').is_empty() {
        return Err("no game id".into());
    }
    let program = PathBuf::from(lines.next().unwrap_or(""));
    let inside = program.components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if !inside || program.as_os_str().is_empty() {
        return Err(format!("not a program on the partition: {program:?}"));
    }
    Ok(Game { id, program })
}

pub fn find() -> Result<Game, String> {
    parse(&fs::read_to_string(format!("{GAME_DIR}/zircon-game.txt")).map_err(|e| format!("zircon-game.txt: {e}"))?)
}

/// The game as a medium for Zircon's interface: a folder with its novadisc.toml and pictures, and `game` leading to its files.
const MEDIUM: &str = "/game/zircon-medium";
const MEDIA_DIR: &str = "/run/zircon-handheld/media";
const INTERFACE: &str = "/usr/bin/zircon-ui";
/// Mirrors the gamepad onto a virtual one: the game sees that one, and the menu over the game can take it away.
const GAMEPADS: &str = "/usr/bin/zircon-input";

pub fn has_interface() -> bool {
    Path::new(INTERFACE).exists() && Path::new(MEDIUM).join("novadisc.toml").exists()
}

/// Zircon's interface in gamescope; it starts the game, draws the menu over it and is the home screen after it.
fn interface(saves: &Path) -> Command {
    let mut c = Command::new("gamescope");
    c.args(["-W", "1920", "-H", "1080", "-r", "120", "--force-orientation", "left", "--rt", "-e", "-f", "--"])
        .args([INTERFACE, "--no-boot", "--media-dir", MEDIA_DIR, "--data-dir"])
        .arg(saves.join("zircon"))
        .current_dir("/")
        .env("gamescope_backend_virtual_connector_strategy", "SingleApplication")
        .env("ZIRCON_HANDHELD", RUNTIME_DIR)
        .env("HOME", saves.join("zircon/user"))
        .env("XDG_DATA_HOME", saves.join("zircon/user/.local/share"));
    surroundings(&mut c, saves);
    c
}

/// What every program on the screen gets.
fn surroundings(c: &mut Command, saves: &Path) {
    c.env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LIBSEAT_BACKEND", "builtin")
        .env("XDG_RUNTIME_DIR", RUNTIME_DIR)
        // An empty layer over the game, kept for Steam's overlay, had gamescope draw every picture again: 85 instead of 127 a second.
        .env("GAMESCOPE_NO_BLANK_OVERLAY_LAYER", "1")
        // It can be up before the kernel's input devices are; they are taken as they come.
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        // Compiled shaders: gamescope's own take 17 s to make again.
        .env("XDG_CACHE_HOME", saves.join("cache"))
        .stdin(Stdio::null());
    if let Some(zone) = crate::clock::zone() {
        c.env("TZ", zone);
    }
}

fn command(game: &Game, saves: &Path) -> Command {
    let own = saves.join("games").join(&game.id);
    let mut c = Command::new("gamescope");
    c.args(["-W", "1920", "-H", "1080", "-r", "120", "--force-orientation", "left", "--rt", "--expose-wayland", "--"])
        .arg(Path::new(GAME_DIR).join(&game.program))
        .current_dir(GAME_DIR)
        .env("HOME", own.join("home"))
        .env("XDG_DATA_HOME", own.join("data"))
        .env("XDG_CONFIG_HOME", own.join("config"));
    surroundings(&mut c, saves);
    c
}

/// Runs in a process group of its own, so that all of it can be ended.
pub fn start(game: &Game) -> Result<Child, String> {
    let saves = Path::new(SAVES_DIR);
    let own = saves.join("games").join(&game.id);
    for d in [own.join("home"), own.join("data"), own.join("config"), saves.join("cache")] {
        fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let mut c = if has_interface() {
        for d in ["zircon/user/.local/share", "zircon"] {
            let _ = fs::create_dir_all(saves.join(d));
        }
        // It lists the folders in MEDIA_DIR; a link there wouldn't count as one.
        let _ = fs::create_dir_all(format!("{MEDIA_DIR}/game"));
        if !Path::new(MEDIA_DIR).join("game/novadisc.toml").exists() {
            crate::mount(MEDIUM, &format!("{MEDIA_DIR}/game"), "", libc::MS_BIND);
        }
        interface(saves)
    } else {
        command(game, saves)
    };
    if let Ok(log) = fs::File::create("/run/zircon-handheld/game.txt") {
        if let Ok(both) = log.try_clone() {
            c.stdout(log).stderr(both);
        }
    }
    let child = c.process_group(0).spawn().map_err(|e| format!("gamescope: {e}"))?;
    if has_interface() {
        let state = saves.join("zircon/input");
        let _ = fs::create_dir_all("/run/zircon-input").and_then(|()| fs::create_dir_all(&state));
        let mut pads = Command::new(GAMEPADS);
        pads.env("ZIRCON_INPUT_STATE", state).stdin(Stdio::null());
        if let Ok(log) = fs::File::create("/run/zircon-handheld/gamepads.txt") {
            if let Ok(both) = log.try_clone() {
                pads.stdout(log).stderr(both);
            }
        }
        // In the same group, so it ends with the rest.
        if let Err(e) = pads.process_group(child.id() as i32).spawn() {
            crate::say(&format!("{GAMEPADS}: {e}"));
        }
    }
    Ok(child)
}

/// Asks the game's processes to end, waits for them, then ends what is left.
pub fn end(child: &mut Child) {
    let group = -(child.id() as i32);
    let gone = || unsafe { libc::kill(group, 0) } != 0;
    unsafe { libc::kill(group, libc::SIGTERM) };
    let asked = Instant::now();
    while asked.elapsed() < TO_END {
        // As PID 1 Zircon inherits the group's orphans: until they are collected they count as there.
        while unsafe { libc::waitpid(group, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
        if gone() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_names_a_game_inside_its_partition() {
        let g = parse("steam:1152310\nescha-native.sh\n").unwrap();
        assert_eq!((g.id.as_str(), g.program.to_str().unwrap()), ("steam-1152310", "escha-native.sh"));
        for bad in ["", "x\n", "x\n/bin/sh\n", "x\n../sh\n", "..\nrun\n", "\nrun\n"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn saves_and_shaders_go_to_the_saves_partition() {
        let c = command(&Game { id: "a".into(), program: "run".into() }, Path::new("/saves"));
        let env = |k: &str| c.get_envs().find(|e| e.0 == k).and_then(|e| e.1).unwrap().to_str().unwrap().to_owned();
        assert_eq!(env("XDG_DATA_HOME"), "/saves/games/a/data");
        assert_eq!(env("XDG_CACHE_HOME"), "/saves/cache");
        assert_eq!(c.get_args().last().unwrap(), "/game/run");
    }

    #[test]
    fn ending_reaches_every_process_and_does_not_wait_for_ever() {
        let run = |script: &str| Command::new("sh").args(["-c", script]).process_group(0).spawn().unwrap();
        let mut polite = run("sleep 60 & wait");
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        end(&mut polite);
        assert!(t.elapsed() < Duration::from_secs(2));
        let mut deaf = run("trap '' TERM; while :; do sleep 0.1; done");
        std::thread::sleep(Duration::from_millis(200));
        end(&mut deaf);
        assert!(t.elapsed() < TO_END + Duration::from_secs(3));
        assert!(deaf.try_wait().unwrap().is_some());
    }
}
