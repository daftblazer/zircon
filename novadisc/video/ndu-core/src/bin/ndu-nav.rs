//! ndu-nav: walk a disc's menus in the terminal, no video.
//!
//!     ndu-nav <disc folder | NDISC folder | disc.json>
//!
//! Type a key and press Enter: w/a/s/d move, o = OK, b = back, p = pop-up,
//! t = top menu, m = skip to main, e = title ended, f = forward 30 s
//! (fires timeline events), q = quit. State is not saved.

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

use ndu_core::nav::Mode;
use ndu_core::{Command, DiscState, Input, Navigator};

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: ndu-nav <disc folder | NDISC folder | disc.json>");
        return ExitCode::from(2);
    };
    let loaded = match ndu_core::load(Path::new(&path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut nav = Navigator::new(loaded.disc, DiscState::default());
    let mut position = 0.0;
    report(&nav.start(), &mut position);

    let stdin = std::io::stdin();
    loop {
        draw(&nav, position);
        print!("> ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let input = match line.trim() {
            "w" => Input::Up,
            "s" => Input::Down,
            "a" => Input::Left,
            "d" => Input::Right,
            "o" | "" => Input::Ok,
            "b" => Input::Back,
            "p" => Input::Popup,
            "t" => Input::TopMenu,
            "m" => Input::SkipToMain,
            "e" => Input::TitleEnded,
            "f" => {
                // Tick in 1 s steps so timeline events fire as in real playback.
                for _ in 0..30 {
                    position += 1.0;
                    report(&nav.tick(position), &mut position);
                }
                continue;
            }
            "q" => break,
            other => {
                println!("unknown key {other:?}");
                continue;
            }
        };
        report(&nav.handle(input), &mut position);
    }
    ExitCode::SUCCESS
}

fn report(cmds: &[Command], position: &mut f64) {
    for c in cmds {
        if let Command::Play { start, .. } = c {
            *position = *start;
        }
        if *c != Command::SaveState {
            println!("  -> {c:?}");
        }
    }
}

fn draw(nav: &Navigator, position: f64) {
    if let Mode::Playing { title, .. } = nav.mode() {
        let name = &nav.disc().titles[title].name;
        println!("\n[playing {title} \"{name}\" at {position:.0}s]");
    }
    let Some(v) = nav.view() else {
        return;
    };
    let overlay = if v.scene.overlay { " (pop-up)" } else { "" };
    println!("\n== {}{overlay} ==", v.id);
    for b in &v.buttons {
        let focus = if b.focused { ">" } else { " " };
        let sel = if b.selected { "*" } else { " " };
        let label = b.button.label.as_deref().unwrap_or(&b.button.id);
        println!(" {focus}{sel} {label}");
    }
}
