//! A plain game (no console protocol): `tests/media/plain-game`'s script, on the host's libraries.
//! It is started with no arguments and its save dir as its home, ready at once, frozen by pause,
//! started again by reset, and quit with SIGTERM.

use std::path::{Path, PathBuf};
use std::time::Duration;

use novadisc_protocol::{Command, Event, GameConfig};
use tokio::time::Instant;
use zircon_launch::{GameSession, LaunchOptions, Program, SessionMsg};

const GAME: &str = include_str!("../../../tests/media/plain-game/game/plain-game");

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

struct Setup {
    _tmp: tempfile::TempDir,
    program: Program,
    opts: LaunchOptions,
}

fn setup(env: &[(&str, &str)]) -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    std::fs::create_dir_all(&game).unwrap();
    let exec = game.join("plain-game");
    write_program(&exec, GAME);
    let opts = LaunchOptions {
        game_dir: game,
        save_dir: tmp.path().join("staging/save"),
        save_root: Some(tmp.path().join("staging")),
        cache_dir: Some(tmp.path().join("cache")),
        config: GameConfig::default(),
        run_dir: tmp.path().join("run"),
        env: env
            .iter()
            .map(|(k, v)| (k.into(), Some(v.into())))
            .collect(),
        wait_for_window: false,
        game_id: None,
        passthrough: false,
    };
    Setup {
        _tmp: tmp,
        program: Program {
            exec: "plain-game".into(),
            windows: false,
            protocol: false,
            args: Vec::new(),
            registry: None,
        },
        opts,
    }
}

fn count(save_dir: &Path) -> u64 {
    std::fs::read_to_string(save_dir.join(".local/share/plain-game/count"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Messages until one matches `want` (within 5 s); returns everything seen, the match last.
async fn until(s: &mut GameSession, want: impl Fn(&SessionMsg) -> bool) -> Vec<SessionMsg> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    loop {
        match s.next_until(deadline).await {
            Ok(Some(m)) => {
                let hit = want(&m);
                seen.push(m);
                if hit {
                    return seen;
                }
            }
            other => panic!("didn't get the expected message: {other:?}, seen {seen:?}"),
        }
    }
}

fn output_with(text: &str) -> impl Fn(&SessionMsg) -> bool + '_ {
    move |m| matches!(m, SessionMsg::Output(l) if l.contains(text))
}

#[tokio::test]
async fn plain_game_pauses_resets_and_quits() {
    let Setup {
        _tmp,
        program,
        opts,
    } = setup(&[]);
    let save: PathBuf = std::path::absolute(&opts.save_dir).unwrap();
    let cache = std::path::absolute(opts.cache_dir.as_ref().unwrap()).unwrap();
    let game = std::path::absolute(&opts.game_dir).unwrap();
    let mut s = GameSession::launch(&program, opts).await.unwrap();
    assert!(s.is_plain());
    assert!(matches!(
        s.next().await,
        Some(SessionMsg::Event(Event::Ready { .. }))
    ));
    let start = until(&mut s, output_with("plain-game: start")).await;
    let SessionMsg::Output(line) = start.last().unwrap() else {
        unreachable!()
    };
    assert_eq!(
        line,
        &format!(
            "plain-game: start at 0, 0 arguments, home {}, cache {}, folder {}",
            save.display(),
            cache.display(),
            game.display()
        )
    );

    tokio::time::sleep(Duration::from_millis(300)).await;
    s.send(Command::Pause).await.unwrap();
    until(&mut s, |m| matches!(m, SessionMsg::Event(Event::Paused))).await;
    until(&mut s, |m| {
        matches!(m, SessionMsg::Event(Event::Saved { .. }))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let frozen = count(&save);
    assert!(frozen > 0, "it counted before the pause");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(count(&save), frozen, "a paused game doesn't run");

    s.send(Command::Resume).await.unwrap();
    until(&mut s, |m| matches!(m, SessionMsg::Event(Event::Resumed))).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(count(&save) > frozen, "it runs again after resume");

    s.send(Command::Reset).await.unwrap();
    let seen = until(&mut s, |m| {
        matches!(m, SessionMsg::Event(Event::Ready { .. }))
    })
    .await;
    assert!(seen.iter().any(output_with("plain-game: quit at")));
    let again = until(&mut s, output_with("plain-game: start at")).await;
    assert!(
        !again.iter().any(output_with("plain-game: start at 0,")),
        "the reset game starts from its save"
    );

    let outcome = s.quit(|_| {}).await;
    // No window to close here: the game leaves on the first signal, SIGINT.
    assert_eq!(outcome.signal, Some("SIGINT"), "{outcome:?}");
    assert!(count(&save) > frozen);
}

#[tokio::test]
async fn plain_game_quitting_by_itself_is_a_normal_end() {
    let Setup {
        _tmp,
        program,
        opts,
    } = setup(&[("PLAIN_GAME_EXIT_AFTER", "3")]);
    let mut s = GameSession::launch(&program, opts).await.unwrap();
    until(&mut s, |m| matches!(m, SessionMsg::ProcessExited(_))).await;
    assert!(s.ended_normally());
}

/// Quits a game whose script is `body`; returns what the quit reported and how long it took.
async fn quit_stubborn(body: &str) -> (zircon_launch::QuitOutcome, Duration) {
    let Setup {
        _tmp,
        program,
        opts,
    } = setup(&[]);
    write_program(
        &opts.game_dir.join("plain-game"),
        &format!("#!/bin/sh\n{body}\necho stubborn\nwhile :; do sleep 0.05; done\n"),
    );
    let mut s = GameSession::launch(&program, opts).await.unwrap();
    until(&mut s, output_with("stubborn")).await;
    let t = std::time::Instant::now();
    let outcome = s.quit(|_| {}).await;
    (outcome, t.elapsed())
}

#[tokio::test]
async fn plain_game_that_ignores_sigint_gets_sigterm_a_second_later() {
    // No window to close here, so SIGINT comes at once and SIGTERM 1 s after it.
    let (outcome, took) = quit_stubborn("trap '' INT").await;
    assert!(!outcome.clean);
    assert_eq!(outcome.signal, Some("SIGTERM"));
    assert!(
        took >= Duration::from_millis(950) && took < Duration::from_millis(2500),
        "{took:?}"
    );
}

#[tokio::test]
async fn plain_game_that_ignores_everything_but_sigkill_is_killed_after_two_seconds() {
    let (outcome, took) = quit_stubborn("trap '' INT TERM").await;
    assert!(!outcome.clean);
    assert_eq!(outcome.signal, Some("SIGKILL"));
    assert!(
        took >= Duration::from_millis(1950) && took < Duration::from_millis(3500),
        "{took:?}"
    );
}

#[tokio::test]
async fn plain_game_that_exits_on_sigint_is_a_quick_quit() {
    let (outcome, took) = quit_stubborn("trap 'exit 0' INT").await;
    assert_eq!(outcome.signal, Some("SIGINT"));
    assert!(took < Duration::from_millis(900), "{took:?}");
}
