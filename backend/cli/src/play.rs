//! `zircon play` (the console in text mode) and `zircon media ...`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Args;
use novadisc_protocol::{CardPurpose, GameConfig};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use zircon_console::{CardStatus, ConsoleConfig, Input, Ui};
use zircon_media::{MediaEvent, MediumKind, dirwatch, udisks};

#[derive(Args)]
pub struct PlayArgs {
    /// Folder of player programs (repeatable). Default: <data>/players, then next to this binary
    #[arg(long = "players")]
    players: Vec<PathBuf>,
    /// Watch subfolders of this folder instead of real drives
    #[arg(long)]
    media_dir: Option<PathBuf>,
    /// Console data (staging, internal card). Default: $XDG_DATA_HOME/zircon
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Default: $XDG_RUNTIME_DIR/zircon
    #[arg(long)]
    run_dir: Option<PathBuf>,
    /// Run games in a window
    #[arg(long)]
    windowed: bool,
    #[arg(long, value_parser = crate::parse_size)]
    size: Option<(u32, u32)>,
    /// Don't print the game's own output
    #[arg(long)]
    quiet_game: bool,
    /// Act as the appliance running this system.toml (tests): system updates are offered
    #[arg(long)]
    system_info: Option<PathBuf>,
    /// With --system-info: the command run as `<cmd> <medium root>` to stage a system update
    #[arg(long, default_value = "/usr/libexec/zircon/request-system-update")]
    system_request: String,
    /// With --system-info: the run folder (helper status, update result, ready mark)
    #[arg(long, default_value = "/run/zircon")]
    system_run_dir: PathBuf,
    /// With --system-info: the command that restarts after an update is staged
    #[arg(long, default_value = "systemctl reboot")]
    system_restart: String,
    /// Act as an appliance with remote debugging (tests): the command run as `<cmd> enable` or
    /// `<cmd> disable`, with the key in the run folder (see --system-run-dir)
    #[arg(long)]
    debug_request: Option<String>,
    /// With --debug-request: the file that exists while debugging is on
    #[arg(long)]
    debug_marker: Option<PathBuf>,
}

pub(crate) fn data_home() -> PathBuf {
    zircon_launch::dirs::data_dir()
}

async fn media_events(dir: Option<PathBuf>) -> Result<mpsc::Receiver<MediaEvent>> {
    Ok(match dir {
        Some(d) => dirwatch::spawn(d),
        None => udisks::spawn()
            .await
            .context("watching drives through udisks2")?,
    })
}

pub async fn play(a: PlayArgs) -> Result<bool> {
    let data_dir = a.data_dir.unwrap_or_else(data_home);
    // The text console has no first-boot screens: they count as shown.
    let mark = data_dir.join(zircon_console::firstboot::DONE_MARK);
    if !mark.exists() {
        std::fs::create_dir_all(&data_dir)?;
        std::fs::write(&mark, "")?;
    }
    let players_dirs = if a.players.is_empty() {
        zircon_console::players::default_dirs(&data_dir)
    } else {
        a.players
    };
    let mut game_config = GameConfig::default();
    game_config.display.fullscreen = !a.windowed;
    if let Some((w, h)) = a.size {
        game_config.display.width = w;
        game_config.display.height = h;
    }
    let cfg = ConsoleConfig {
        players_dirs,
        data_dir,
        run_dir: a.run_dir.unwrap_or_else(crate::default_run_dir),
        game_config,
        wait_for_window: false,
        cache_dir: zircon_launch::dirs::cache_dir(),
        system: match &a.system_info {
            Some(f) => Some(zircon_console::SystemSetup {
                info: zircon_updates::system::SystemInfo::load(f)
                    .with_context(|| format!("{} isn't a system.toml", f.display()))?,
                request: a
                    .system_request
                    .split_whitespace()
                    .map(String::from)
                    .collect(),
                run_dir: a.system_run_dir.clone(),
                restart: a
                    .system_restart
                    .split_whitespace()
                    .map(String::from)
                    .collect(),
            }),
            None => None,
        },
        debug: a
            .debug_request
            .as_ref()
            .zip(a.debug_marker.clone())
            .map(|(cmd, marker)| zircon_console::debug::DebugSetup {
                request: cmd.split_whitespace().map(String::from).collect(),
                run_dir: a.system_run_dir.clone(),
                marker,
                user: "zircon".into(),
            }),
        installer: None,
        display: Default::default(),
        sound: Default::default(),
    };
    let media = media_events(a.media_dir).await?;
    let (input_tx, input_rx) = mpsc::channel(8);
    let (ui_tx, mut ui_rx) = mpsc::channel(64);
    let console = tokio::spawn(zircon_console::run(cfg, media, input_rx, ui_tx));

    let start = Instant::now();
    let quiet = a.quiet_game;
    let printer = tokio::spawn(async move {
        while let Some(u) = ui_rx.recv().await {
            if quiet && matches!(u, Ui::CoreOutput { .. }) {
                continue;
            }
            println!("[{:8.3}s] {}", start.elapsed().as_secs_f64(), describe(&u));
        }
    });

    println!(
        "commands: menu, resume, reset, quit, internal, card <n>, card cancel, \
         updates <auto|ask|off>, yes, no, pin NNNN, pin-cancel, pin-set, pin-change, pin-off, saves, format <drive>, restore <place> <id> <entry>, \
         sleep, poweroff, exit"
    );
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let input = match line.trim() {
            "" => continue,
            "menu" | "pause" => Input::OpenMenu,
            "resume" => Input::Resume,
            "reset" => Input::Reset,
            "quit" => Input::Quit,
            "not-now" => Input::NotNow,
            "internal" => Input::SaveToInternal,
            "saves" => Input::OpenSaveManager,
            "settings" => Input::OpenSettings,
            "yes" => Input::UpdateAnswer(true),
            "no" => Input::UpdateAnswer(false),
            "pin-cancel" => Input::PinCancel,
            "pin-set" => Input::PinSet,
            "pin-change" => Input::PinChange,
            "pin-off" => Input::PinOff,
            other if other.starts_with("pin ") => Input::PinEntered(other[4..].trim().into()),
            "check-updates" => Input::CheckUpdates,
            "forget-update-source" => Input::ForgetUpdateSource,
            "debug-off" => Input::DebugOff,
            other if other.starts_with("updates ") => Input::SetUpdates(other[8..].trim().into()),
            other if other.starts_with("language ") => Input::SetLanguage(other[9..].trim().into()),
            other if other.starts_with("format ") => Input::FormatDrive {
                key: other[7..].trim().into(),
            },
            // restore <place tag> <cart id> <entry>
            other if other.starts_with("restore ") => {
                let mut w = other[8..].split_whitespace();
                match (w.next(), w.next(), w.next()) {
                    (Some(place), Some(cart_id), Some(entry)) => Input::RestoreSave {
                        cart_id: cart_id.into(),
                        place: place.into(),
                        entry: entry.into(),
                    },
                    _ => {
                        println!("? restore <place> <cart id> <entry>");
                        continue;
                    }
                }
            }
            other if other.starts_with("delete-install ") => {
                Input::DeleteInstall(other[15..].trim().into())
            }
            "card cancel" => Input::ChooseCard(None),
            other if other.starts_with("card ") => match other[5..].trim().parse::<usize>() {
                Ok(n) if n >= 1 => Input::ChooseCard(Some(n - 1)),
                _ => {
                    println!("? card <number> or card cancel");
                    continue;
                }
            },
            // What logind's PrepareForSleep / PrepareForShutdown do (power::watch).
            "sleep" | "poweroff" => {
                let kind = if line.trim() == "sleep" {
                    zircon_console::power::PowerKind::Sleep
                } else {
                    zircon_console::power::PowerKind::Shutdown
                };
                zircon_console::power::prepare(&input_tx, kind).await;
                println!(
                    "[{:8.3}s] ready for {}",
                    start.elapsed().as_secs_f64(),
                    line.trim()
                );
                continue;
            }
            "exit" => break,
            other => {
                println!("? unknown command \"{other}\"");
                continue;
            }
        };
        if input_tx.send(input).await.is_err() {
            break;
        }
    }
    drop(input_tx); // the console quits a running game and returns
    console.await?;
    printer.await?;
    Ok(true)
}

fn card(c: &CardStatus) -> String {
    match c {
        CardStatus::None => "no memory card".into(),
        CardStatus::Card { name, free_bytes } => format!(
            "memory card \"{name}\" ({} MB free)",
            free_bytes / 1_000_000
        ),
    }
}

/// One line per UI state; the exit test greps these.
fn describe(u: &Ui) -> String {
    match u {
        Ui::InsertScreen {
            disc:
                Some(zircon_console::InsertedDisc {
                    title,
                    wanted: Some([n, total]),
                    ..
                }),
            ..
        } => format!("INSERT DISC {n} of {total}: {title}"),
        Ui::InsertScreen { card: c, .. } => {
            format!("INSERT SCREEN: Insert a game or disc [{}]", card(c))
        }
        Ui::Card { card: c } => format!("card: {}", card(c)),
        Ui::Loading { title, art, .. } => match art {
            Some(a) => format!("LOADING: {title} (art {a})"),
            None => format!("LOADING: {title}"),
        },
        Ui::Problem { message } => format!("PROBLEM: {message}"),
        Ui::Playing {
            title,
            saves_to,
            video: false,
        } => format!("PLAYING: {title} (saves to {saves_to})"),
        Ui::Playing { title, .. } => format!("PLAYING: {title} (video)"),
        Ui::Reading => "READING the disc...".into(),
        Ui::Installing { title, done, total } => {
            format!("INSTALLING {title}: {done} of {total} bytes")
        }
        Ui::Paused => "PAUSED (in-game menu)".into(),
        Ui::Resumed => "RESUMED".into(),
        Ui::Saved { to } => format!("SAVED to {to}"),
        Ui::SavesWaiting { message } => format!("SAVES WAITING: {message}"),
        Ui::CardRemoved { card, slot } => format!(
            "CARD REMOVED: {card}{} removed. Insert a card or choose Save to internal memory",
            slot.map(|n| format!(" (slot {n})")).unwrap_or_default()
        ),
        Ui::CanResume => "CAN RESUME".into(),
        Ui::SafeToRemove => "SAFE TO REMOVE".into(),
        Ui::CoreOutput { line } => format!("game | {line}"),
        Ui::Info { message } => format!("info: {message}"),
        Ui::Log { message } => format!("log: {message}"),
        Ui::ChooseCard {
            slot,
            purpose,
            options,
        } => {
            let list: Vec<String> = options
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    format!(
                        "{}) {}{}",
                        i + 1,
                        o.name,
                        if o.has_save { " [has a save]" } else { "" }
                    )
                })
                .collect();
            format!(
                "CHOOSE CARD{} to {}: {}  (type: card <n> | card cancel)",
                if *slot == 1 {
                    String::new()
                } else {
                    format!(" for slot {slot}")
                },
                if *purpose == CardPurpose::Load {
                    "load"
                } else {
                    "save"
                },
                list.join("  ")
            )
        }
        Ui::CardPickerClosed => "card picker closed".into(),
        Ui::SaveManager { places, drives } => {
            let list: Vec<String> = places
                .iter()
                .map(|p| format!("{} ({} saves)", p.name, p.saves.len()))
                .collect();
            let mut out = format!("SAVE MANAGER: {}", list.join(", "));
            for p in places {
                for s in &p.saves {
                    let entries: Vec<&str> = s.history.iter().map(|h| h.entry.as_str()).collect();
                    out += &format!(
                        "\n  save {} {} history [{}]",
                        p.tag,
                        s.cart_id,
                        entries.join(" ")
                    );
                }
            }
            for d in drives {
                out += &format!(
                    "\n  DRIVE {} ({}{})",
                    d.key,
                    d.name,
                    if d.needs_format {
                        ", needs formatting"
                    } else {
                        ""
                    }
                );
            }
            out
        }
        Ui::Settings {
            updates,
            language,
            installs,
            update_source,
            debug,
            update_pin,
            ..
        } => {
            format!(
                "SETTINGS: updates: {updates}, update address: {update_source:?}, remote debugging: {} [{}], update PIN: {}, language: {language}, installed games: {}",
                if debug.on { "on" } else { "off" },
                debug.addresses.join(", "),
                if *update_pin { "on" } else { "off" },
                installs.len()
            )
        }
        Ui::FirstBoot { outputs, links } => format!(
            "FIRST BOOT: {} display outputs, {} network adapters",
            outputs.len(),
            links.len()
        ),
        Ui::PinClosed => "PIN QUESTION CLOSED".to_string(),
        Ui::PinAsk { title, notice } => format!(
            "PIN QUESTION: {title}{} (type: pin NNNN | pin-cancel)",
            if notice.is_empty() {
                String::new()
            } else {
                format!(" NOTICE: {notice}")
            }
        ),
        Ui::UpdateAsk {
            question,
            details,
            warning,
            yes,
            no,
        } => format!(
            "UPDATE QUESTION: {question} [{}]{} (type: yes = {yes} | no = {no})",
            details.join("; "),
            if warning.is_empty() {
                String::new()
            } else {
                format!(" WARNING: {warning}")
            }
        ),
        Ui::Updating {
            item,
            done,
            total,
            step,
            fraction,
        } => {
            format!(
                "UPDATING {}/{total}: {item} {step} {}",
                done + 1,
                fraction.map_or(String::new(), |f| format!("{:.0}%", f * 100.0))
            )
        }
        Ui::Display { modes, setting, .. } => {
            format!("DISPLAY: {} modes, {setting:?}", modes.len())
        }
        Ui::DisplayKeep { seconds, .. } => format!("KEEP THIS DISPLAY MODE? {seconds} s"),
        Ui::RestartSession => "RESTART SESSION".into(),
        Ui::Sound {
            volume, channel, ..
        } => format!("SOUND: volume {volume:?}, channels {channel:?}"),
        Ui::Installer(v) => format!("INSTALLER: {}", v.phase),
    }
}

pub async fn watch(dir: Option<PathBuf>) -> Result<bool> {
    let mut rx = media_events(dir).await?;
    println!("watching for discs and memory cards (Ctrl+C to stop)");
    while let Some(ev) = rx.recv().await {
        match ev {
            MediaEvent::Inserted(m) => println!(
                "inserted {} at {}{}: {}",
                m.device,
                m.root.display(),
                if m.read_only { " (read-only)" } else { "" },
                kind(&m.kind)
            ),
            MediaEvent::Removed { key } => println!("removed {key}"),
            MediaEvent::Disc { drive, present } => {
                println!("{drive}: disc {}", if present { "in" } else { "out" })
            }
            MediaEvent::UsbDrive(d) => println!("usb drive {} ({})", d.device, d.model),
            MediaEvent::UsbDriveGone { key } => println!("usb drive gone {key}"),
        }
    }
    Ok(true)
}

fn kind(k: &MediumKind) -> String {
    match k {
        MediumKind::Game(Ok(d)) => format!(
            "game \"{}\" ({}, disc {}/{}), {} launch {}",
            d.title,
            d.id,
            d.disc.map_or(1, |x| x[0]),
            d.disc.map_or(1, |x| x[1]),
            d.launch.len(),
            if d.launch.len() == 1 {
                "entry"
            } else {
                "entries"
            }
        ),
        MediumKind::Game(Err(p)) => format!("game disc, unusable: {p} -> \"{}\"", p.message()),
        MediumKind::Video(Ok(h)) => format!("video \"{}\" ({})", h.title, h.id),
        MediumKind::Video(Err(p)) => format!("video disc, unusable: {p} -> \"{}\"", p.message()),
        MediumKind::Card(Ok(c)) => format!("memory card \"{}\" ({})", c.name, c.id),
        MediumKind::Card(Err(p)) => format!("memory card, unusable: {p}"),
        MediumKind::Updates => "update drive".into(),
        MediumKind::Other => "not a Zircon medium (an external player may recognise it)".into(),
    }
}

pub fn check_medium(root: &Path) -> Result<bool> {
    let Some(k) = zircon_media::classify(root) else {
        println!("{}: not a readable folder", root.display());
        return Ok(false);
    };
    println!("{}", kind(&k));
    match &k {
        MediumKind::Game(Ok(m)) => {
            // What this machine would run.
            match zircon_launch::choose(m) {
                Ok(p) => println!(
                    "would run launch entry {} ({}){}",
                    p.index + 1,
                    p.program.exec,
                    if p.program.protocol {
                        ", speaking the console protocol"
                    } else {
                        ""
                    }
                ),
                Err(e) => println!("{e}"),
            }
            Ok(true)
        }
        MediumKind::Game(Err(_)) | MediumKind::Video(Err(_)) | MediumKind::Card(Err(_)) => {
            Ok(false)
        }
        _ => Ok(true),
    }
}
