//! Scripted sessions for tests: steps separated by `;` or newlines.
//!
//! - `wait <secs>`
//! - `press <button>` (a b x y start back up down left right): a short press on the virtual pad
//! - `hold <button>[+<button>...] <secs>`: hold together (e.g. `hold back+start 1.3` opens the menu)
//! - `shot <file.png>`: a screenshot of the whole screen (gamescopectl in gamescope, else grim)
//! - `act <name> [arg]`: an action as if chosen in the UI
//! - `run <shell command>`: e.g. copy a cartridge folder into the watched media folder
//! - `exit`: quit the shell

use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::sync::mpsc;
use zircon_console::Input;

use crate::gamepad::{Button, PadCmd};

pub fn spawn(
    script: String,
    pad: Sender<PadCmd>,
    input: mpsc::Sender<Input>,
    exit: impl FnOnce() + Send + 'static,
) {
    std::thread::Builder::new()
        .name("script".into())
        .spawn(move || {
            // Give the virtual pad time to be noticed.
            std::thread::sleep(Duration::from_millis(300));
            for raw in script.split([';', '\n']) {
                let words: Vec<&str> = raw.split_whitespace().collect();
                let Some((&cmd, args)) = words.split_first() else {
                    continue;
                };
                println!("script: {}", raw.trim());
                match (cmd, args) {
                    ("wait", [s]) => std::thread::sleep(secs(s)),
                    ("press", [b]) => {
                        if let Some(b) = Button::parse(b) {
                            let _ = pad.send(PadCmd::Set(b, true));
                            std::thread::sleep(Duration::from_millis(90));
                            let _ = pad.send(PadCmd::Set(b, false));
                            std::thread::sleep(Duration::from_millis(150));
                        }
                    }
                    ("hold", [bs, s]) => {
                        let buttons: Vec<Button> =
                            bs.split('+').filter_map(Button::parse).collect();
                        for &b in &buttons {
                            let _ = pad.send(PadCmd::Set(b, true));
                        }
                        std::thread::sleep(secs(s));
                        for &b in &buttons {
                            let _ = pad.send(PadCmd::Set(b, false));
                        }
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    ("shot", [path]) => {
                        // grim in cage, gamescopectl in gamescope.
                        // At most 10 s: gamescopectl waits for a new frame, and a game that draws
                        // nothing (a first start building its prefix) would hold the script.
                        let run = |cmd: &str, args: &[&str]| {
                            std::process::Command::new("timeout")
                                .arg("10")
                                .arg(cmd)
                                .args(args)
                                .stderr(std::process::Stdio::null())
                                .status()
                                .is_ok_and(|s| s.success())
                        };
                        let ok = if crate::input_link::under_gamescope() {
                            run("gamescopectl", &["screenshot", path])
                        } else {
                            run("grim", &[path])
                        };
                        if !ok {
                            println!("script: screenshot failed (no gamescopectl or grim, or no compositor?)");
                        }
                        std::thread::sleep(Duration::from_millis(400));
                    }
                    ("act", [name, rest @ ..]) => {
                        let arg = rest.join(" ");
                        let i = match *name {
                            "menu" => Some(Input::OpenMenu),
                            "resume" => Some(Input::Resume),
                            "quit" => Some(Input::Quit),
                            "saves" => Some(Input::OpenSaveManager),
                            "card" => Some(Input::ChooseCard(arg.parse().ok())),
                            _ => None,
                        };
                        if let Some(i) = i {
                            let _ = input.blocking_send(i);
                        }
                    }
                    ("run", rest) if !rest.is_empty() => {
                        let _ = std::process::Command::new("sh")
                            .arg("-c")
                            .arg(rest.join(" "))
                            .status();
                    }
                    ("exit", []) => break,
                    _ => println!("script: can't parse \"{}\"", raw.trim()),
                }
            }
            exit();
        })
        .expect("starting the script thread");
}

fn secs(s: &str) -> Duration {
    Duration::from_secs_f64(s.trim_end_matches('s').parse().unwrap_or(0.0))
}
