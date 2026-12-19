//! A Windows game (a `windows-x86_64` launch entry): `tests/media/windows-game`'s .exe, run in
//! Zircon's Wine. It needs `ZIRCON_WINE` and `ZIRCON_WINE_PREFIX` (a Wine tree and a template
//! prefix made with it) and fails without them. It opens a window, so it is ignored by default:
//! `tests/quit-test.sh` runs it on a headless display.

use std::path::{Path, PathBuf};
use std::time::Duration;

use novadisc_protocol::{Command, Event, GameConfig};
use tokio::time::Instant;
use zircon_launch::{GameSession, LaunchOptions, Program, SessionMsg};

const PACKAGE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/media/windows-game"
);

fn exe() -> PathBuf {
    let ok = std::process::Command::new("make")
        .arg("-s")
        .arg("-C")
        .arg(PACKAGE)
        .status()
        .unwrap()
        .success();
    assert!(
        ok,
        "make -C tests/media/windows-game failed (needs clang, lld, llvm-dlltool)"
    );
    Path::new(PACKAGE).join("bin/windows-game.exe")
}

fn options(tmp: &Path, env: &[(&str, &str)]) -> LaunchOptions {
    for var in ["ZIRCON_WINE", "ZIRCON_WINE_PREFIX"] {
        assert!(
            std::env::var_os(var).is_some(),
            "set {var} (a Wine tree and a template prefix, see docs/zircon.md)"
        );
    }
    LaunchOptions {
        game_dir: tmp.join("game"),
        save_dir: tmp.join("staging/save"),
        save_root: Some(tmp.join("staging")),
        cache_dir: Some(tmp.join("cache")),
        config: GameConfig::default(),
        run_dir: tmp.join("run"),
        env: env
            .iter()
            .map(|(k, v)| (k.into(), Some(v.into())))
            .collect(),
        wait_for_window: false,
        game_id: None,
        passthrough: false,
    }
}

fn count(save: &Path) -> u64 {
    std::fs::read_to_string(save.join("windows/AppData/Roaming/windows-game/count"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// The game's counter in the registry copy in the save dir.
fn registry_count(save: &Path) -> u64 {
    let Ok(text) = std::fs::read_to_string(save.join("user.reg")) else {
        return 0;
    };
    let mut in_key = false;
    for line in text.lines() {
        if line.starts_with('[') {
            in_key = line.starts_with("[Software\\\\NovaDisc\\\\windows-game]");
        } else if in_key && let Some(hex) = line.strip_prefix("\"count\"=dword:") {
            return u64::from_str_radix(hex.trim(), 16).unwrap_or(0);
        }
    }
    0
}

async fn until(s: &mut GameSession, secs: u64, want: impl Fn(&SessionMsg) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match s.next_until(deadline).await {
            Ok(Some(m)) if want(&m) => return,
            Ok(Some(_)) => {}
            other => panic!("didn't get the expected message: {other:?}"),
        }
    }
}

async fn until_counting(save: &Path, above: u64) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while count(save) <= above {
        assert!(Instant::now() < deadline, "the game didn't start counting");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
#[ignore = "opens a window: run by tests/quit-test.sh on a headless display"]
async fn windows_game_pauses_resets_quits_and_keeps_its_saves() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("game")).unwrap();
    std::fs::copy(exe(), tmp.path().join("game/windows-game.exe")).unwrap();
    let program = Program {
        exec: "windows-game.exe".into(),
        windows: true,
        protocol: false,
        args: Vec::new(),
        registry: None,
    };
    let save = tmp.path().join("staging/save");

    let mut s = GameSession::launch(&program, options(tmp.path(), &[]))
        .await
        .unwrap();
    assert!(s.is_plain());
    until(&mut s, 5, |m| {
        matches!(m, SessionMsg::Event(Event::Ready { .. }))
    })
    .await;
    // The first start copies the template prefix.
    until_counting(&save, 0).await;

    s.send(Command::Pause).await.unwrap();
    until(&mut s, 5, |m| {
        matches!(m, SessionMsg::Event(Event::Saved { .. }))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let frozen = count(&save);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&save), frozen, "a paused game doesn't run");
    s.send(Command::Resume).await.unwrap();
    until(&mut s, 5, |m| {
        matches!(m, SessionMsg::Event(Event::Resumed))
    })
    .await;
    until_counting(&save, frozen).await;

    // Reset: quit and start again; the registry was kept in between.
    s.send(Command::Reset).await.unwrap();
    until(&mut s, 30, |m| {
        matches!(m, SessionMsg::Event(Event::Ready { .. }))
    })
    .await;
    let reg_after_reset = registry_count(&save);
    assert!(
        reg_after_reset > 0,
        "the registry is in the save after a reset"
    );
    let before = count(&save);
    until_counting(&save, before).await;

    let outcome = s.quit(|_| {}).await;
    assert!(outcome.clean, "{outcome:?}");
    let reg = registry_count(&save);
    assert!(
        reg > reg_after_reset,
        "the registry was saved on quit ({reg})"
    );
    let windows = save.join("windows");
    assert!(
        windows.join("AppData/Local/Temp").is_symlink(),
        "temp stays in the cache"
    );
    assert!(
        tmp.path()
            .join("cache/prefix/drive_c/users/player")
            .is_symlink(),
        "the Windows user folder is the save's"
    );
    // The prefix is a copy of the template (its marker), and the shader caches stay out of the save.
    assert!(tmp.path().join("cache/prefix/zircon-wine.toml").is_file());
    assert!(tmp.path().join("cache/shaders").is_dir());
    drop(s);

    // A fresh prefix (cache cleared) with the saves kept: the game carries on from them, and
    // quitting by itself with status 0 is a normal end.
    std::fs::remove_dir_all(tmp.path().join("cache")).unwrap();
    let saved = count(&save);
    let mut s = GameSession::launch(
        &program,
        options(tmp.path(), &[("WINDOWS_GAME_EXIT_AFTER", "5")]),
    )
    .await
    .unwrap();
    until(&mut s, 90, |m| matches!(m, SessionMsg::ProcessExited(_))).await;
    assert!(s.ended_normally(), "{:?}", s.status());
    assert_eq!(count(&save), saved + 5, "it went on from the saved count");
    assert_eq!(
        registry_count(&save),
        reg + 5,
        "and from the saved registry"
    );
}
