//! What a drive's own files ask (an update address, a debugging key), fetching updates from the
//! address over the network, and remote debugging's switch.

use zircon_media::{Medium, MediumKind};
use zircon_updates::net;

use super::{FileAsk, NET_KEY, NetEvent, Stage, UpdateFlow};
use crate::debug::{self, DebugKey};
use crate::{Console, Ui};

impl Console {
    /// The questions a drive's `zircon-update-source.txt` and `zircon-debug.pub` ask, if it
    /// has them (a file that can't be used says why instead). `None`: no such file.
    pub(super) fn drive_files(&self, m: &Medium) -> Option<Vec<Result<FileAsk, String>>> {
        let mut asks = Vec::new();
        if let Ok(text) = std::fs::read_to_string(m.root.join(net::SOURCE_FILE)) {
            asks.push(
                net::parse_source(&text)
                    .map(FileAsk::Source)
                    .map_err(|e| format!("{}: {e}", net::SOURCE_FILE)),
            );
        }
        if self.cfg.debug.is_some()
            && let Some(key) = debug::read_drive_key(&m.root)
        {
            asks.push(
                key.map(FileAsk::Debug)
                    .map_err(|e| format!("{}: {e}", debug::DRIVE_FILE)),
            );
        }
        (!asks.is_empty()).then_some(asks)
    }

    /// Asks about what `m`'s files say, once per insertion. `true` while a question is open.
    pub(super) async fn check_drive_files(&mut self, m: &Medium) -> bool {
        if !self.files_checked.insert(m.key.clone()) {
            return false;
        }
        let Some(found) = self.drive_files(m) else {
            return false;
        };
        let mut asks = Vec::new();
        for f in found {
            match f {
                // Asking about what is already so would only be noise.
                Ok(FileAsk::Source(url)) if url == self.update_source => {}
                Ok(FileAsk::Debug(key))
                    if self.cfg.debug.as_ref().is_some_and(|d| d.allows(&key)) => {}
                Ok(a) => asks.push(a),
                Err(e) => self.send(Ui::Info { message: e }).await,
            }
        }
        if asks.is_empty() {
            return false;
        }
        self.ask_files(m.clone(), asks).await;
        true
    }

    pub(super) async fn ask_files(&mut self, medium: Medium, asks: Vec<FileAsk>) {
        let ui = match &asks[0] {
            FileAsk::Source(url) => Ui::UpdateAsk {
                question: "Fetch updates from this address?".into(),
                details: vec![
                    url.clone(),
                    "Every update is checked before it installs, so the address itself \
                     needn't be trusted"
                        .into(),
                ],
                warning: String::new(),
                yes: "Use this address".into(),
                no: "Not now".into(),
            },
            FileAsk::Debug(key) => Ui::UpdateAsk {
                question: "Allow remote debugging from this key?".into(),
                details: vec![
                    format!("Key {}", key.fingerprint()),
                    if key.comment.is_empty() {
                        key.kind.clone()
                    } else {
                        format!("{} ({})", key.comment, key.kind)
                    },
                ],
                warning: "Whoever holds this key can log in to the console until you switch \
                          it off in Settings"
                    .into(),
                yes: "Allow".into(),
                no: "Not now".into(),
            },
        };
        self.send(ui).await;
        self.flow = Some(UpdateFlow {
            medium,
            ready: Vec::new(),
            stage: Stage::Files(asks),
        });
    }

    pub(super) async fn accept_file(&mut self, ask: FileAsk) {
        match ask {
            FileAsk::Source(url) => {
                self.update_source = url.clone();
                self.save_settings().await;
                self.send(Ui::Info {
                    message: format!("Updates will come from {url}"),
                })
                .await;
                self.check_network(false).await;
            }
            FileAsk::Debug(key) => self.debug_on(&key).await,
        }
    }

    /// Settings > Update address > Forget.
    pub(crate) async fn forget_update_source(&mut self) {
        self.update_source.clear();
        self.save_settings().await;
        let _ = std::fs::remove_dir_all(net::cache_root(&self.cfg.data_dir));
        self.show_settings().await;
    }

    // ---- over the network ----

    /// Fetches updates from the update address in the background (`manual`: the player asked,
    /// so it says what happened; otherwise only questions and refusals show). What comes is
    /// offered like a drive's packages.
    pub(crate) async fn check_network(&mut self, manual: bool) {
        if self.update_source.is_empty() {
            let _ = std::fs::remove_dir_all(net::cache_root(&self.cfg.data_dir));
            if manual {
                self.notice_settings(
                    "No update address is set. Put zircon-update-source.txt on a drive and insert it",
                )
                .await;
            }
            return;
        }
        if self.updates_policy == "off" {
            if manual {
                self.notice_settings("Updates are switched off in Settings")
                    .await;
            }
            return;
        }
        if self.net.busy.is_some() || self.game.is_some() {
            if manual {
                self.notice_settings("Already checking for updates").await;
            }
            return;
        }
        self.net.busy = Some(manual);
        self.net.shown = false;
        if manual {
            // A toast: Settings stays up; a download that follows has its progress screen.
            self.send(Ui::Info {
                message: "Checking for updates".into(),
            })
            .await;
        }
        let (base, installed) = (self.update_source.clone(), self.installed());
        let cache = net::cache_root(&self.cfg.data_dir);
        let tx = self.net.tx.clone();
        tokio::task::spawn_blocking(move || {
            let progress = tx.clone();
            let result = net::fetch(
                &base,
                &installed,
                zircon_launch::ids::host_arch(),
                &cache,
                &mut |p| {
                    let _ = progress.blocking_send(NetEvent::Progress {
                        item: p.item.to_string(),
                        done: p.done,
                        total: p.total,
                    });
                },
            );
            let _ = tx.blocking_send(NetEvent::Done { manual, result });
        });
    }

    /// A notice, then back to where the player was: Settings, or the home screen if a download's
    /// progress screen (`shown`) replaced it.
    async fn notice_settings(&mut self, message: &str) {
        self.send(Ui::Info {
            message: message.into(),
        })
        .await;
        self.back_from_check().await;
    }

    async fn back_from_check(&mut self) {
        if std::mem::take(&mut self.net.shown) {
            self.send(self.insert_screen()).await;
        } else {
            self.show_settings().await;
        }
    }

    pub(crate) async fn network_event(&mut self, ev: NetEvent) {
        let (manual, result) = match ev {
            NetEvent::Progress { item, done, total } => {
                if self.net.busy == Some(true) && total > 0 {
                    self.net.shown = true;
                    self.send(Ui::Updating {
                        item: format!("Downloading {item}"),
                        done,
                        total,
                        step: String::new(),
                        fraction: None,
                    })
                    .await;
                }
                return;
            }
            NetEvent::Done { manual, result } => (manual, result),
        };
        self.net.busy = None;
        let fetched = match result {
            Ok(f) => f,
            Err(e) => {
                self.send(Ui::Log {
                    message: format!("Update address {}: {e}", self.update_source),
                })
                .await;
                if manual {
                    self.notice_settings(&format!("Couldn't check for updates: {e}"))
                        .await;
                }
                return;
            }
        };
        // A refused package is worth knowing about whoever asked.
        for r in &fetched.refused {
            self.send(Ui::Info {
                message: format!("An update was refused: {r}"),
            })
            .await;
        }
        for i in &fetched.interrupted {
            self.send(Ui::Log {
                message: format!("Update download interrupted: {i}"),
            })
            .await;
        }
        if fetched.ready.is_empty() {
            if manual {
                let message = if !fetched.interrupted.is_empty() {
                    "The download was interrupted. Check again to continue it"
                } else if !fetched.refused.is_empty() {
                    "Nothing could be installed from the update address"
                } else {
                    "The console is up to date"
                };
                self.notice_settings(message).await;
            }
            return;
        }
        let m = Medium {
            key: NET_KEY.into(),
            device: "the update address".into(),
            root: net::cache_root(&self.cfg.data_dir),
            read_only: false,
            disc: false,
            dev_folder: false,
            kind: MediumKind::Updates,
        };
        self.checked_updates.remove(NET_KEY);
        self.media_inserted(m).await;
        if manual && self.flow.is_none() && self.game.is_none() {
            self.back_from_check().await;
        }
    }

    // ---- remote debugging ----

    /// Settings: what remote debugging is doing.
    pub(crate) fn debug_status(&self) -> crate::DebugStatus {
        match &self.cfg.debug {
            None => crate::DebugStatus::default(),
            Some(d) => crate::DebugStatus {
                available: true,
                on: d.is_on(),
                addresses: if d.is_on() {
                    debug::addresses()
                } else {
                    Vec::new()
                },
                user: d.user.clone(),
            },
        }
    }

    /// Asks the root helper (`enable` with `key`, or `disable`); whether it's on afterwards.
    async fn debug_request(&self, what: &str, key: Option<&DebugKey>) -> bool {
        let Some(d) = self.cfg.debug.clone() else {
            return false;
        };
        let key_file = d.run_dir.join(debug::REQUEST_KEY);
        if let Some(key) = key {
            let _ = std::fs::create_dir_all(&d.run_dir);
            if std::fs::write(&key_file, format!("{}\n", key.line())).is_err() {
                return false;
            }
        }
        if let Some((prog, args)) = d.request.split_first() {
            let ran = tokio::process::Command::new(prog)
                .args(args)
                .arg(what)
                .status()
                .await;
            self.send(Ui::Log {
                message: format!("Remote debugging {what}: {ran:?}"),
            })
            .await;
        }
        let _ = std::fs::remove_file(&key_file);
        d.is_on()
    }

    async fn debug_on(&mut self, key: &DebugKey) {
        let on = self.debug_request("enable", Some(key)).await;
        let message = match (&self.cfg.debug, on) {
            (Some(d), true) => {
                let ips = debug::addresses();
                format!(
                    "Remote debugging is on: ssh {}@{}",
                    d.user,
                    ips.first().map_or("<this console>", String::as_str)
                )
            }
            _ => "Remote debugging couldn't be switched on".into(),
        };
        self.send(Ui::Info { message }).await;
    }

    /// Settings > Remote debugging > switch off.
    pub(crate) async fn debug_off(&mut self) {
        let message = if self.debug_request("disable", None).await {
            "Remote debugging couldn't be switched off"
        } else {
            "Remote debugging is off"
        };
        self.notice_settings(message).await;
    }
}
