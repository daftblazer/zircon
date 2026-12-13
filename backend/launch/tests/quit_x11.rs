//! Quitting a plain game by closing its window, on a real X display (run by
//! `tests/quit-test.sh` inside the headless compositor; ignored otherwise).
//!
//! The "game" is a shell script that ignores SIGINT and SIGTERM and leaves when told to; the
//! test gives it an X window (`_NET_WM_PID` = the game) that, on `WM_DELETE_WINDOW`, tells the
//! script to leave, like a game's close handler. The quit must need no signal.

use std::time::Duration;

use opendisc_protocol::GameConfig;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, CreateWindowAux, PropMode, WindowClass};
use x11rb::wrapper::ConnectionExt as _;
use zircon_launch::{GameSession, LaunchOptions, Program, SessionMsg};

const SCRIPT: &str = "#!/bin/sh\ntrap '' INT TERM\necho up\nwhile [ ! -f close-requested ]; do sleep 0.05; done\nexit 0\n";

/// Writes a program the test then runs. Another process makes the file: a file this process had
/// open for writing can still be open in a child another test thread is just starting, and then
/// running it fails with "text file busy".
fn write_program(path: &std::path::Path, text: &str) {
    let src = path.with_extension("src");
    std::fs::write(&src, text).unwrap();
    let ok = std::process::Command::new("install")
        .args(["-m", "755", "--"])
        .arg(&src)
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "install {}", path.display());
    std::fs::remove_file(&src).unwrap();
}

#[tokio::test]
#[ignore = "needs an X display: tests/quit-test.sh"]
async fn closing_the_window_quits_a_game_that_ignores_signals() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    std::fs::create_dir_all(&game).unwrap();
    let exec = game.join("g");
    write_program(&exec, SCRIPT);
    let opts = LaunchOptions {
        game_dir: game.clone(),
        save_dir: tmp.path().join("staging/save"),
        save_root: None,
        cache_dir: None,
        config: GameConfig::default(),
        run_dir: tmp.path().join("run"),
        env: Vec::new(),
        wait_for_window: false,
        game_id: None,
        passthrough: false,
    };
    let program = Program {
        exec: "g".into(),
        ..Program::default()
    };
    let mut s = GameSession::launch(&program, opts).await.unwrap();
    let pid = s.pid() as u32;

    // The game's window, answered by a thread of its own.
    let flag = game.join("close-requested");
    let (conn, screen) = x11rb::connect(None).expect("no X display");
    let root = conn.setup().roots[screen].root;
    let win = conn.generate_id().unwrap();
    conn.create_window(
        0,
        win,
        root,
        0,
        0,
        200,
        100,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    let atom = |n: &[u8]| conn.intern_atom(false, n).unwrap().reply().unwrap().atom;
    let (pid_atom, protocols, delete) = (
        atom(b"_NET_WM_PID"),
        atom(b"WM_PROTOCOLS"),
        atom(b"WM_DELETE_WINDOW"),
    );
    conn.change_property32(PropMode::REPLACE, win, pid_atom, AtomEnum::CARDINAL, &[pid])
        .unwrap();
    conn.change_property32(PropMode::REPLACE, win, protocols, AtomEnum::ATOM, &[delete])
        .unwrap();
    conn.map_window(win).unwrap();
    conn.flush().unwrap();
    let handler = std::thread::spawn(move || {
        while let Ok(ev) = conn.wait_for_event() {
            if let Event::ClientMessage(m) = ev
                && m.type_ == protocols
                && m.data.as_data32()[0] == delete
            {
                std::fs::write(&flag, "").unwrap();
                return true;
            }
        }
        false
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match s.next_until(deadline).await {
            Ok(Some(SessionMsg::Output(l))) if l == "up" => break,
            Ok(Some(_)) => {}
            other => panic!("the game didn't start: {other:?}"),
        }
    }
    let t = std::time::Instant::now();
    let outcome = s.quit(|_| {}).await;
    assert!(
        handler.join().unwrap(),
        "the window never got WM_DELETE_WINDOW"
    );
    assert_eq!(outcome.signal, None, "{outcome:?}");
    assert!(outcome.clean);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}
