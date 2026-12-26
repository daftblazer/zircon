//! What the console is started with: folders, the appliance's helpers, and the walker's stand-ins.

use std::path::{Path, PathBuf};

use novadisc_protocol::GameConfig;
use zircon_console::ConsoleConfig;

/// The folders and switches the command line gives.
pub struct Paths {
    pub players: Vec<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub run_dir: Option<PathBuf>,
    pub windowed: bool,
    pub appliance: bool,
    pub installer: bool,
}

/// On the appliance image: the running system (`<prefix>/lib/zircon/system.toml`, next to the
/// shipped cores) and how to update it.
fn appliance_system() -> Option<zircon_console::SystemSetup> {
    let prefix = prefix()?;
    let info = zircon_updates::system::SystemInfo::load(&prefix.join("lib/zircon/system.toml"))?;
    Some(zircon_console::SystemSetup {
        info,
        request: vec![
            prefix
                .join("libexec/zircon/request-system-update")
                .display()
                .to_string(),
        ],
        run_dir: PathBuf::from("/run/zircon"),
        restart: vec!["systemctl".into(), "reboot".into()],
    })
}

/// `<prefix>` of `<prefix>/bin/zircon-ui`.
fn prefix() -> Option<PathBuf> {
    Some(
        std::env::current_exe()
            .ok()?
            .parent()?
            .parent()?
            .to_path_buf(),
    )
}

/// Remote debugging on the appliance: the helper's request script, the sshd drop-in that exists
/// while it's on.
fn appliance_debug() -> Option<zircon_console::debug::DebugSetup> {
    let prefix = prefix()?;
    Some(zircon_console::debug::DebugSetup {
        request: vec![
            prefix
                .join("libexec/zircon/request-debug")
                .display()
                .to_string(),
        ],
        run_dir: PathBuf::from("/run/zircon"),
        marker: PathBuf::from(zircon_console::debug::DEBUG_KEYS_FILE),
        user: "zircon".into(),
    })
}

/// The walk's stand-in for the debug helper: a script that makes or removes the marker file.
#[cfg(feature = "walk")]
pub fn walk_debug(work: &Path) -> Option<zircon_console::debug::DebugSetup> {
    use std::os::unix::fs::PermissionsExt;
    let marker = work.join("debug-on");
    let script = work.join("request-debug");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$1\" in enable) touch '{m}' ;; disable) rm -f '{m}' ;; esac\n",
            m = marker.display()
        ),
    )
    .ok()?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).ok()?;
    Some(zircon_console::debug::DebugSetup {
        request: vec![script.display().to_string()],
        run_dir: work.join("run"),
        marker,
        user: "zircon".into(),
    })
}

/// The installer stick: its root helper's request script, the status folder, the stick's mark.
fn appliance_installer() -> Option<zircon_console::installer::InstallerSetup> {
    let prefix = prefix()?;
    Some(zircon_console::installer::InstallerSetup {
        request: vec![
            prefix
                .join("libexec/zircon/request-install-system")
                .display()
                .to_string(),
        ],
        run_dir: PathBuf::from("/run/zircon"),
        restart: vec!["systemctl".into(), "reboot".into()],
        medium: PathBuf::from("/dev/disk/by-label").join(zircon_console::installer::MEDIUM_LABEL),
        lsblk: "lsblk".into(),
    })
}

/// Where the display's modes come from: the connector, except in the UI walk, which gets a
/// made-up display (the machine's own screens stay out of it) and a restart that is only pretended.
fn display_setup(walk: bool) -> zircon_console::display::DisplaySetup {
    use zircon_console::display::{DisplaySetup, Mode, ModeSource};
    if !walk {
        return DisplaySetup::default();
    }
    let mode = |width, height, hz| Mode { width, height, hz };
    DisplaySetup {
        modes: ModeSource::Fixed(vec![
            mode(1280, 720, 60),
            mode(1920, 1080, 60),
            mode(1920, 1080, 120),
            mode(2560, 1440, 60),
            mode(3840, 2160, 60),
            mode(3840, 2160, 120),
        ]),
        simulate_restart: true,
    }
}

/// The console's configuration. `debug` replaces the appliance helper (the walker's stand-in);
/// `walk` gives it the made-up display.
pub fn console_config(
    p: Paths,
    debug: Option<zircon_console::debug::DebugSetup>,
    walk: bool,
) -> ConsoleConfig {
    let data_dir = p.data_dir.unwrap_or_else(zircon_launch::dirs::data_dir);
    let run_dir = p.run_dir.unwrap_or_else(zircon_launch::dirs::run_dir);
    let mut game_config = GameConfig::default();
    game_config.display.fullscreen = !p.windowed;
    game_config.device.handheld = crate::handheld::dir().is_some();
    ConsoleConfig {
        players_dirs: if p.players.is_empty() {
            zircon_console::players::default_dirs(&data_dir)
        } else {
            p.players
        },
        data_dir,
        run_dir,
        game_config,
        wait_for_window: true,
        in_place: crate::handheld::dir().is_some(),
        cache_dir: zircon_launch::dirs::cache_dir(),
        system: if p.appliance {
            appliance_system()
        } else {
            None
        },
        debug: if p.appliance {
            appliance_debug()
        } else {
            debug
        },
        installer: if p.installer {
            appliance_installer()
        } else {
            None
        },
        display: display_setup(walk),
        sound: Default::default(),
    }
}

#[allow(dead_code)]
fn _unused(_: &Path) {}
