//! The UI's side of `zircon_console`: runs the console on a background tokio runtime, brings
//! its `Ui` states (and gamepad actions and input-service events) to the UI as [`Event`]s, and
//! turns the player's choices ([`Handle::act`]) into the console's `Input`s.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::Instant;

use tokio::sync::mpsc;
use zircon_console::{ConsoleConfig, Input, Ui};

use crate::gamepad::{self, PadCmd};
use crate::input_link;

/// Everything the UI hears about from outside its own thread.
#[derive(Debug)]
pub enum Event {
    /// A state from the console.
    Ui(Box<Ui>),
    /// A navigation action from a gamepad (see gamepad.rs), or `exit` from a script.
    Nav(&'static str),
    /// An event from the input service as JSON: `{"event": "pads", ...}`, `link`, `game`, `state`...
    Input(String),
}

/// What the console was started with.
pub struct Config {
    pub console: ConsoleConfig,
    pub media_dir: Option<std::path::PathBuf>,
    pub script: Option<String>,
    /// Power off really powers off (appliance image); otherwise it quits the UI.
    pub appliance: bool,
    /// The UI walker: no gamepad thread, no logind, no real input service.
    pub walk: bool,
    /// With `walk`: the stand-in input service answers (the Controllers screens have pads).
    pub fake_input: bool,
}

/// The way back to the console.
#[derive(Clone)]
pub struct Handle {
    input: mpsc::Sender<Input>,
    appliance: bool,
}

static START: OnceLock<Instant> = OnceLock::new();

/// How many actions were sent and how many of them the console has no input for (the walker
/// counts both: an action that does nothing is an effect, one nobody handles is a problem).
pub static ACTS: AtomicUsize = AtomicUsize::new(0);
pub static UNKNOWN_ACTS: AtomicUsize = AtomicUsize::new(0);

pub fn log(line: &str) {
    use std::io::Write;
    let start = START.get_or_init(Instant::now);
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "[{:8.3}s] {line}", start.elapsed().as_secs_f64());
    let _ = out.flush();
}

/// Starts the console, the gamepad thread, the input link and the script (if any).
pub fn start(cfg: Config) -> (Handle, mpsc::UnboundedReceiver<Event>) {
    let (events_tx, events_rx) = mpsc::unbounded_channel::<Event>();
    let (input_tx, input_rx) = mpsc::channel::<Input>(32);

    // The console, on a tokio runtime; its Ui states go to the UI.
    let console_cfg = cfg.console.clone();
    let media_dir = cfg.media_dir.clone();
    let power_input = input_tx.clone();
    let walk = cfg.walk;
    let tx = events_tx.clone();
    std::thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            rt.block_on(async move {
                let media = match media_dir {
                    Some(d) => zircon_media::dirwatch::spawn(d),
                    None => match zircon_media::udisks::spawn().await {
                        Ok(rx) => rx,
                        Err(e) => {
                            log(&format!(
                                "udisks2 unavailable ({e}); no drives will be detected"
                            ));
                            mpsc::channel(1).1
                        }
                    },
                };
                // Sleep and power-off wait for the game's saves (logind delay lock).
                if !walk {
                    tokio::spawn(async move {
                        if let Err(e) = zircon_console::power::watch(power_input).await {
                            log(&format!(
                                "logind unavailable ({e}); sleep won't save games first"
                            ));
                        }
                    });
                }
                let (ui_tx, mut ui_rx) = mpsc::channel(64);
                let console =
                    tokio::spawn(zircon_console::run(console_cfg, media, input_rx, ui_tx));
                while let Some(u) = ui_rx.recv().await {
                    log(&format!(
                        "ui {}",
                        serde_json::to_string(&u).unwrap_or_default()
                    ));
                    // The UI is gone: stop this console.
                    if tx.send(Event::Ui(Box::new(u))).is_err() {
                        break;
                    }
                }
                let _ = console.await;
            });
        })
        .expect("starting the console thread");

    // Gamepads.
    let (pad_tx, pad_rx) = std_mpsc::channel::<PadCmd>();
    if cfg.walk {
        std::mem::forget(pad_rx);
    } else {
        let tx = events_tx.clone();
        gamepad::spawn(
            move |a| {
                log(&format!("pad {a}"));
                let _ = tx.send(Event::Nav(a));
            },
            pad_rx,
            cfg.script.is_some(),
        );
    }

    // The input service: pads, layouts, mouse mode. (The UI walker brings a stand-in.)
    if !cfg.walk || cfg.fake_input {
        let tx = events_tx.clone();
        input_link::spawn(
            move |json| {
                let _ = tx.send(Event::Input(json));
            },
            cfg.walk,
        );
    }

    // A test script drives the virtual pad (and can take screenshots).
    if let Some(script) = cfg.script.clone() {
        let tx = events_tx.clone();
        crate::script::spawn(script, pad_tx, input_tx.clone(), move || {
            let _ = tx.send(Event::Nav("exit"));
        });
    } else {
        std::mem::forget(pad_tx); // keep the pad thread's channel open
    }

    (
        Handle {
            input: input_tx,
            appliance: cfg.appliance,
        },
        events_rx,
    )
}

impl Handle {
    #[cfg(test)]
    /// A handle to no console: every action is dropped (tests).
    pub fn detached(appliance: bool) -> Handle {
        let (input, _rx) = mpsc::channel(1);
        Handle { input, appliance }
    }

    /// The player's action (the names the screens use; see [`input_for`]).
    pub fn act(&self, name: &str, arg: &str) {
        log(&format!("act {name} {arg}"));
        ACTS.fetch_add(1, Ordering::Relaxed);
        // A handheld's system does both, and ends or stops the game first.
        if crate::handheld::dir().is_some() && matches!(name, "poweroff" | "sleep") {
            crate::handheld::ask(if name == "sleep" { "sleep" } else { "off" }, 0);
            return;
        }
        if name == "poweroff" || name == "restart" {
            // On the appliance: through logind, so the console still saves the game first
            // (power::watch). Elsewhere Power off is Exit, and the app quits.
            if self.appliance {
                let verb = if name == "restart" {
                    "reboot"
                } else {
                    "poweroff"
                };
                let _ = std::process::Command::new("systemctl").arg(verb).spawn();
            }
            return;
        }
        match input_for(name, arg) {
            Some(input) => {
                let _ = self.input.try_send(input);
            }
            None => {
                UNKNOWN_ACTS.fetch_add(1, Ordering::Relaxed);
                log(&format!("unknown action {name}"));
            }
        }
    }
}

/// The console's `Input` for an action name (`menu` `resume` `reset` `quit` `internal` `saves`
/// `settings` `card` (arg: index or "cancel") `copy`/`move`/`delete`/`restore` (arg: JSON)
/// `language` `appearance` `accent` `startup-disc` `play-disc` `not-now` `eject-disc` `display` `display-apply` (arg: JSON
/// {width, height, hz, vrr}; no size = Automatic) `display-keep` `display-revert` `sound`
/// `volume` `channels` `speaker-test` (arg: start or stop) `updates` ...).
pub fn input_for(name: &str, arg: &str) -> Option<Input> {
    let json = || serde_json::from_str::<serde_json::Value>(arg).unwrap_or_default();
    let field = |v: &serde_json::Value, k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let arg_s = || arg.to_string();
    Some(match name {
        "menu" => Input::OpenMenu,
        "resume" => Input::Resume,
        "reset" => Input::Reset,
        "quit" => Input::Quit,
        "internal" => Input::SaveToInternal,
        "saves" => Input::OpenSaveManager,
        "settings" => Input::OpenSettings,
        "display" => Input::OpenDisplay,
        "display-apply" => {
            let v = json();
            let n = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0) as u32;
            let (width, height, hz) = (n("width"), n("height"), n("hz"));
            Input::ApplyDisplay {
                // No size means Automatic.
                mode: (width > 0 && height > 0 && hz > 0)
                    .then_some(zircon_console::display::Mode { width, height, hz }),
                vrr: v.get("vrr").and_then(|x| x.as_bool()).unwrap_or(false),
            }
        }
        "display-keep" => Input::DisplayAnswer(true),
        "display-revert" => Input::DisplayAnswer(false),
        "sound" => Input::OpenSound,
        "volume" => Input::SetVolume(arg.parse().unwrap_or(0)),
        "channels" => Input::SetChannels(arg_s()),
        "speaker-test" => Input::TestSpeakers(arg == "start"),
        "updates" => Input::SetUpdates(arg_s()),
        "update-yes" => Input::UpdateAnswer(true),
        "update-no" => Input::UpdateAnswer(false),
        "pin" => Input::PinEntered(arg_s()),
        "pin-cancel" => Input::PinCancel,
        "pin-set" => Input::PinSet,
        "pin-change" => Input::PinChange,
        "pin-off" => Input::PinOff,
        "check-updates" => Input::CheckUpdates,
        "forget-update-source" => Input::ForgetUpdateSource,
        "debug-off" => Input::DebugOff,
        "appearance" => Input::SetAppearance(arg_s()),
        "accent" => Input::SetAccent(arg_s()),
        "startup-disc" => Input::SetStartupDisc(arg_s()),
        "internal-saves" => Input::SetInternalSaves(arg_s()),
        "rename-card" => {
            let v = json();
            Input::RenameCard {
                place: field(&v, "place"),
                name: field(&v, "name"),
            }
        }
        "play-disc" => Input::PlayDisc,
        "not-now" => Input::NotNow,
        "eject-disc" => Input::EjectDisc,
        "language" => Input::SetLanguage(arg_s()),
        "time-zone" => Input::SetTimezone(arg_s()),
        "first-boot-done" => Input::FirstBootDone,
        "install-to" => Input::InstallTo(arg_s()),
        "installer-rescan" => Input::InstallerRescan,
        "installer-restart" => Input::InstallerRestart,
        "display-mode" => {
            let v = json();
            Input::SetDisplayMode {
                output: field(&v, "output"),
                mode: field(&v, "mode"),
            }
        }
        "delete-install" => Input::DeleteInstall(arg_s()),
        "ui-ready" => Input::UiReady,
        "copy" | "move" => {
            let v = json();
            let (cart_id, from, to) = (field(&v, "cart_id"), field(&v, "from"), field(&v, "to"));
            if name == "copy" {
                Input::CopySave { cart_id, from, to }
            } else {
                Input::MoveSave { cart_id, from, to }
            }
        }
        "delete" => {
            let v = json();
            Input::DeleteSave {
                cart_id: field(&v, "cart_id"),
                place: field(&v, "place"),
            }
        }
        "restore" => {
            let v = json();
            Input::RestoreSave {
                cart_id: field(&v, "cart_id"),
                place: field(&v, "place"),
                entry: field(&v, "entry"),
            }
        }
        "format-drive" => Input::FormatDrive { key: arg_s() },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_map_to_inputs() {
        assert_eq!(input_for("menu", ""), Some(Input::OpenMenu));
        assert_eq!(input_for("volume", "35"), Some(Input::SetVolume(35)));
        assert_eq!(input_for("eject-disc", ""), Some(Input::EjectDisc));
        assert_eq!(input_for("nope", ""), None);
    }

    #[test]
    fn automatic_display_has_no_mode() {
        let i = input_for(
            "display-apply",
            r#"{"width":0,"height":0,"hz":0,"vrr":true}"#,
        );
        assert_eq!(
            i,
            Some(Input::ApplyDisplay {
                mode: None,
                vrr: true
            })
        );
        let i = input_for(
            "display-apply",
            r#"{"width":1920,"height":1080,"hz":60,"vrr":false}"#,
        );
        assert!(matches!(
            i,
            Some(Input::ApplyDisplay {
                mode: Some(_),
                vrr: false
            })
        ));
    }

    #[test]
    fn copy_reads_its_fields() {
        let i = input_for("copy", r#"{"cart_id":"a","from":"internal","to":"card:x"}"#);
        assert_eq!(
            i,
            Some(Input::CopySave {
                cart_id: "a".into(),
                from: "internal".into(),
                to: "card:x".into()
            })
        );
    }
}
