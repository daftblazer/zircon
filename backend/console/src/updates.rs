//! Installing from the `.hpkg` files in a medium's `/updates/` (see "When updates happen" in
//! `docs/repository-format.md`): on the insert screen only, once per insertion; a cartridge's
//! own packages before its game starts.

use tokio::sync::mpsc;
use zircon_media::{Medium, MediumKind};
use zircon_updates::net::Fetched;
use zircon_updates::{Installed, Key, Package, Planned, Trust, TrustStore, pack, system};

mod network;
pub(crate) mod pin;

use crate::debug::DebugKey;
use crate::{Console, Ui};

/// The key of the folder the network cache stands in as a medium.
pub(crate) const NET_KEY: &str = "network:updates";

/// What the background download tells the console.
pub(crate) enum NetEvent {
    Progress {
        item: String,
        done: u32,
        total: u32,
    },
    /// Finished; `manual`: the player asked for it (Settings), it wasn't the automatic check.
    Done {
        manual: bool,
        result: Result<Fetched, String>,
    },
}

/// The background download from the update address.
pub(crate) struct Network {
    tx: mpsc::Sender<NetEvent>,
    pub(crate) events: mpsc::Receiver<NetEvent>,
    /// A download is running; `true` if the player asked for it.
    busy: Option<bool>,
    /// A download's progress screen is up (it replaced Settings).
    shown: bool,
}

impl Network {
    pub(crate) fn new() -> Self {
        let (tx, events) = mpsc::channel(16);
        Network {
            tx,
            events,
            busy: None,
            shown: false,
        }
    }
}

/// A file on a drive that asks the player something.
enum FileAsk {
    /// `zircon-update-source.txt`: the address to fetch updates from.
    Source(String),
    /// `zircon-debug.pub`: the key allowed to log in.
    Debug(DebugKey),
}

/// A medium's packages being dealt with: a question is on screen.
pub(crate) struct UpdateFlow {
    medium: Medium,
    /// The packages whose signer is trusted (and system images, which no signer decides): what's
    /// offered once the questions are answered.
    ready: Vec<Package>,
    stage: Stage,
}

/// Packages signed by a key the console doesn't trust yet, asked about once per key.
struct TrustAsk {
    signer: String,
    key: Key,
    /// Another key is trusted under this name.
    changed: bool,
    packs: Vec<Package>,
}

impl UpdateFlow {
    /// Saying yes would start a system update or allow remote debugging: what the update PIN
    /// guards.
    fn guarded(&self) -> bool {
        match &self.stage {
            Stage::Install { asked, .. } => asked.iter().any(|p| p.package.kind == "system"),
            Stage::Files(asks) => matches!(asks.first(), Some(FileAsk::Debug(_))),
            Stage::Trust(_) => false,
        }
    }
}

enum Stage {
    /// "Trust updates from <name>?" about the first of these.
    Trust(Vec<TrustAsk>),
    /// What the drive's own files ask (an update address, a debugging key), one question each.
    Files(Vec<FileAsk>),
    /// "Install from <name>?": `asked` if yes; `auto` (automatic updates) either way.
    Install {
        auto: Vec<Planned>,
        asked: Vec<Planned>,
    },
}

/// `auto` (updates install by themselves, new things ask), `ask` (everything asks), `off`.
pub const POLICIES: &[&str] = &["auto", "ask", "off"];

fn sizes(list: &[Planned]) -> String {
    let mb = list.iter().map(|p| p.package.size).sum::<u64>() >> 20;
    if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{} MB", mb.max(1))
    }
}

fn line(p: &Planned) -> String {
    match &p.from {
        Some(from) => format!("{} (update from {from})", p.package.label()),
        None => p.package.label(),
    }
}

/// How often the helper's progress file is looked at while it stages a system update.
const STAGE_POLL: std::time::Duration = std::time::Duration::from_millis(300);

/// The helper's progress (`zircon system stage` writes it as JSON), if there is one.
fn read_stage_progress(file: &std::path::Path) -> Option<system::Progress> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// The update screen for one staging: the package, the step in progress and one bar over all
/// steps (the package count is 1: the system update is staged on its own).
fn stage_ui(item: &str, p: &system::Progress) -> Ui {
    Ui::Updating {
        item: item.to_string(),
        done: 0,
        total: 1,
        step: p.step.label().into(),
        fraction: Some(p.fraction.clamp(0.0, 1.0) as f32),
    }
}

impl Console {
    /// A medium was inserted (or its turn came): deal with its repository, then with the medium
    /// itself (a cartridge starts).
    pub(crate) async fn media_inserted(&mut self, m: Medium) {
        if self.flow.is_some() || self.game.is_some() {
            // One thing at a time: after the question, or after the game.
            if matches!(m.kind, MediumKind::Game(_) | MediumKind::Video(_)) && self.game.is_some() {
                self.cartridge_inserted(m.clone()).await;
            }
            if zircon_updates::has_packs(&m.root)
                || self.drive_files(&m).is_some()
                || self.flow.is_some()
            {
                self.waiting_media.push(m);
            }
            return;
        }
        if self.check_drive_files(&m).await || self.check_updates(&m).await {
            return; // a question is open; the medium's turn comes after it
        }
        if matches!(m.kind, MediumKind::Game(_) | MediumKind::Video(_)) {
            self.cartridge_inserted(m).await;
        }
    }

    /// Media that waited for a question or a game, in insertion order.
    pub(crate) async fn drain_waiting(&mut self) {
        while self.flow.is_none() && self.game.is_none() && !self.waiting_media.is_empty() {
            let m = self.waiting_media.remove(0);
            let present = self
                .cartridges
                .iter()
                .chain(self.update_drives.iter())
                .any(|c| c.key == m.key)
                || self.cards.iter().any(|c| c.key == m.key)
                || m.key == NET_KEY;
            if present {
                self.media_inserted(m).await;
            }
        }
    }

    pub(crate) fn media_removed_updates(&mut self, key: &str) -> bool {
        self.checked_updates.remove(key);
        self.files_checked.remove(key);
        self.waiting_media.retain(|m| m.key != key);
        if self.flow.as_ref().is_some_and(|f| f.medium.key == key) {
            self.flow = None;
            if self.pin.as_ref().is_some_and(|t| t.gates_flow()) {
                self.pin = None;
            }
            return true;
        }
        false
    }

    /// Checks `m`'s packages once per insertion. `true` while a question is open.
    pub(crate) async fn check_updates(&mut self, m: &Medium) -> bool {
        if self.updates_policy == "off"
            || !zircon_updates::has_packs(&m.root)
            || !self.checked_updates.insert(m.key.clone())
        {
            return false;
        }
        let (packs, bad) = pack::scan(&m.root);
        for e in bad {
            self.send(Ui::Log {
                message: format!("Updates on {}: {e}", m.device),
            })
            .await;
        }
        if packs.is_empty() {
            self.send(Ui::Info {
                message: "This drive's updates can't be used".into(),
            })
            .await;
            return false;
        }
        let store = TrustStore::load(&self.cfg.data_dir);
        let mut ready = Vec::new();
        let mut asks: Vec<TrustAsk> = Vec::new();
        for p in packs {
            // A system image isn't held to a signer (the person at the console decides, and the
            // root helper checks the signature); the trust store doesn't count for it.
            let trust = if p.kind == "system" {
                Trust::Trusted
            } else {
                store.status(&p.signer, &p.key)
            };
            if trust == Trust::Trusted {
                ready.push(p);
            } else if let Some(a) = asks.iter_mut().find(|a| a.key == p.key) {
                a.packs.push(p);
            } else {
                asks.push(TrustAsk {
                    signer: p.signer.clone(),
                    key: p.key.clone(),
                    changed: trust == Trust::Changed,
                    packs: vec![p],
                });
            }
        }
        if asks.is_empty() {
            return self.offer(m.clone(), ready).await;
        }
        self.ask_trust(m.clone(), ready, asks).await
    }

    /// Asks about the first of `asks`.
    async fn ask_trust(&mut self, m: Medium, ready: Vec<Package>, asks: Vec<TrustAsk>) -> bool {
        let a = &asks[0];
        let mut details = vec![format!("Key {}", a.key.id())];
        details.extend(a.packs.iter().map(Package::label).take(6));
        let warning = if a.changed {
            format!(
                "The key for \"{}\" has changed. Only trust it if you expected this.",
                a.signer
            )
        } else {
            String::new()
        };
        self.send(Ui::UpdateAsk {
            question: format!("Trust updates from \"{}\"?", a.signer),
            details,
            warning,
            yes: "Trust".into(),
            no: "Not now".into(),
        })
        .await;
        self.flow = Some(UpdateFlow {
            medium: m,
            ready,
            stage: Stage::Trust(asks),
        });
        true
    }

    /// Trusted packages: install updates (when automatic) and ask about the rest. `true`
    /// while a question is open.
    async fn offer(&mut self, m: Medium, packs: Vec<Package>) -> bool {
        let installed = self.installed();
        let plan = zircon_updates::plan(&packs, &installed, zircon_launch::ids::host_arch());
        for (p, why) in &plan.skipped {
            self.send(Ui::Log {
                message: format!("Not installing {}: {why}", p.label()),
            })
            .await;
        }
        let (auto, mut asked): (Vec<Planned>, Vec<Planned>) = if self.updates_policy == "auto" {
            (plan.updates, plan.new)
        } else {
            (
                Vec::new(),
                plan.updates.into_iter().chain(plan.new).collect(),
            )
        };
        // A system update always asks: the console restarts for it.
        let (system, auto): (Vec<Planned>, Vec<Planned>) =
            auto.into_iter().partition(|p| p.package.kind == "system");
        asked.extend(system);
        if asked.is_empty() {
            if !auto.is_empty() {
                self.install(&m, auto).await;
            }
            return false;
        }
        let mut details: Vec<String> = asked.iter().map(line).collect();
        details.push(format!("{} in all", sizes(&asked)));
        let restarts = asked.iter().any(|p| p.package.kind == "system");
        if let Some(p) = asked.iter().find(|p| p.package.kind == "system") {
            // Who made it: no signer is required, so the person decides.
            details.push(format!(
                "From \"{}\", key {}",
                p.package.signer,
                p.package.key.id()
            ));
            details.push("The console restarts to finish".into());
        }
        let mut signers: Vec<&str> = asked.iter().map(|p| p.package.signer.as_str()).collect();
        signers.dedup();
        self.send(Ui::UpdateAsk {
            question: if restarts {
                "Install a system update?".into()
            } else if let [one] = signers.as_slice() {
                format!("Install from \"{one}\"?")
            } else {
                "Install these updates?".into()
            },
            details,
            warning: String::new(),
            yes: if restarts {
                "Install and restart".into()
            } else {
                "Install".into()
            },
            no: "Not now".into(),
        })
        .await;
        self.flow = Some(UpdateFlow {
            medium: m,
            ready: Vec::new(),
            stage: Stage::Install { auto, asked },
        });
        true
    }

    /// The answer to the open question. A yes to something the update PIN guards asks for the
    /// PIN first (the question stays open until then).
    pub(crate) async fn update_answer(&mut self, yes: bool) {
        if self.pin.is_some() {
            return; // the PIN question is the open one
        }
        let Some(flow) = self.flow.take() else { return };
        if yes && self.update_pin.is_some() && flow.guarded() {
            self.flow = Some(flow);
            self.ask_gate_pin().await;
            return;
        }
        self.answer_flow(flow, yes).await;
    }

    /// Carries out the answer to a question (the PIN, if one guards it, has been given).
    async fn answer_flow(&mut self, flow: UpdateFlow, yes: bool) {
        let UpdateFlow {
            medium,
            mut ready,
            stage,
        } = flow;
        match stage {
            Stage::Files(mut asks) => {
                let a = asks.remove(0);
                if yes {
                    self.accept_file(a).await;
                }
                if !asks.is_empty() {
                    self.ask_files(medium, asks).await;
                    return;
                }
                // The drive's updates, if it has any, come after its files.
                if self.check_updates(&medium).await {
                    return;
                }
            }
            Stage::Trust(mut asks) => {
                let a = asks.remove(0);
                if yes {
                    let mut store = TrustStore::load(&self.cfg.data_dir);
                    store.trust(&a.signer, &a.key);
                    if let Err(e) = store.save(&self.cfg.data_dir) {
                        self.send(Ui::Log {
                            message: format!("Couldn't store the trusted key: {e}"),
                        })
                        .await;
                    }
                    ready.extend(a.packs);
                }
                if !asks.is_empty() {
                    self.ask_trust(medium, ready, asks).await;
                    return;
                }
                if self.offer(medium.clone(), ready).await {
                    return;
                }
            }
            Stage::Install { auto, asked } => {
                let list = if yes {
                    auto.into_iter().chain(asked).collect()
                } else {
                    auto
                };
                if !list.is_empty() {
                    self.install(&medium, list).await;
                }
            }
        }
        self.medium_done(medium).await;
    }

    /// The question about `m` is over: the medium's own turn (a cartridge starts), then
    /// whatever waited.
    async fn medium_done(&mut self, m: Medium) {
        let present = self.cartridges.iter().any(|c| c.key == m.key);
        if matches!(m.kind, MediumKind::Game(_) | MediumKind::Video(_)) && present {
            self.cartridge_inserted(m).await;
        } else if self.game.is_none() {
            self.send(self.insert_screen()).await;
        }
        self.drain_waiting().await;
    }

    /// Installs `list` (requirements checked again: the user may have said no to some), with a
    /// progress screen and a summary.
    async fn install(&mut self, medium: &Medium, list: Vec<Planned>) {
        let installed = self.installed();
        let (system, mut list): (Vec<Planned>, Vec<Planned>) =
            list.into_iter().partition(|p| p.package.kind == "system");
        for (p, why) in zircon_updates::drop_unmet(&mut list, &installed) {
            self.send(Ui::Info {
                message: format!("{} wasn't installed: it {why}", p.label()),
            })
            .await;
        }
        // Packages that others need come first.
        list.sort_by_key(|p| !p.package.requires.is_empty());
        let total = list.len() as u32;
        let (mut updated, mut added) = (Vec::new(), Vec::new());
        for (i, p) in list.into_iter().enumerate() {
            self.send(Ui::Updating {
                item: p.package.label(),
                done: i as u32,
                total,
                step: String::new(),
                fraction: None,
            })
            .await;
            let (pkg, data) = (p.package.clone(), self.cfg.data_dir.clone());
            let result = tokio::task::spawn_blocking(move || zircon_updates::install(&pkg, &data))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            match result {
                Ok(dir) => {
                    self.send(Ui::Log {
                        message: format!("Installed {} at {}", p.package.label(), dir.display()),
                    })
                    .await;
                    if p.from.is_some() {
                        updated.push(p.package.label());
                    } else {
                        added.push(p.package.label());
                    }
                }
                Err(e) => {
                    self.send(Ui::Log {
                        message: format!("Installing {} failed: {e}", p.package.label()),
                    })
                    .await;
                    self.send(Ui::Info {
                        message: format!("{} couldn't be installed", p.package.label()),
                    })
                    .await;
                }
            }
        }
        let mut summary = Vec::new();
        if !updated.is_empty() {
            summary.push(format!("Updated: {}", updated.join(", ")));
        }
        if !added.is_empty() {
            summary.push(format!("Installed: {}", added.join(", ")));
        }
        if !summary.is_empty() {
            self.send(Ui::Info {
                message: summary.join(". "),
            })
            .await;
        }
        // Last: it ends with a restart.
        let staged = match system.into_iter().next() {
            Some(p) => self.stage_system(medium, &p).await,
            None => false,
        };
        // What came over the network is installed or staged: the copies aren't needed.
        if medium.key == NET_KEY {
            let _ = std::fs::remove_dir_all(medium.root.join(zircon_updates::REPO_DIR));
        }
        if staged {
            return;
        }
        // Off the progress screen (a cartridge's game shows its loading screen next).
        if self.game.is_none() {
            self.send(self.insert_screen()).await;
        }
    }

    /// What's installed, with the running system on the appliance.
    fn installed(&self) -> Installed {
        let mut i = Installed::scan(&self.cfg.data_dir);
        if let Some(sys) = &self.cfg.system {
            i.add("system", &sys.info.id, &sys.info.version);
        }
        i
    }

    /// Asks the root helper to stage the system update on `medium`; it checks the package
    /// itself against the image's keys. `true` once it's staged and the console is restarting.
    async fn stage_system(&mut self, medium: &Medium, p: &Planned) -> bool {
        let Some(sys) = self.cfg.system.clone() else {
            return false;
        };
        let medium = medium.root.clone();
        let item = p.package.label();
        self.send(Ui::Updating {
            item: item.clone(),
            done: 0,
            total: 1,
            step: system::Step::Copying.label().into(),
            fraction: Some(0.0),
        })
        .await;
        let status_file = sys.run_dir.join(system::STATUS_FILE);
        let progress_file = sys.run_dir.join(system::PROGRESS_FILE);
        let _ = std::fs::remove_file(&status_file);
        let _ = std::fs::remove_file(&progress_file);
        let (prog, args) = match sys.request.split_first() {
            Some((prog, args)) => (prog.clone(), args.to_vec()),
            None => return false,
        };
        let ran = match tokio::process::Command::new(&prog)
            .args(&args)
            .arg(&medium)
            .spawn()
        {
            // While the helper copies, checks and installs, its progress file moves the bar.
            Ok(mut child) => {
                let mut shown: Option<system::Progress> = None;
                loop {
                    tokio::select! {
                        done = child.wait() => break done,
                        _ = tokio::time::sleep(STAGE_POLL) => {
                            let now = read_stage_progress(&progress_file);
                            if now.is_some() && now != shown {
                                shown = now;
                                if let Some(p) = now {
                                    self.send(stage_ui(&item, &p)).await;
                                }
                            }
                        }
                    }
                }
            }
            Err(e) => Err(e),
        };
        let status: Option<system::Status> = std::fs::read_to_string(&status_file)
            .ok()
            .and_then(|t| toml::from_str(&t).ok());
        self.send(Ui::Log {
            message: format!("System update: {ran:?}, {status:?}"),
        })
        .await;
        match status {
            Some(s) if s.result == "staged" => {
                self.send(Ui::Info {
                    message: format!(
                        "{} is installed. The console restarts now",
                        p.package.label()
                    ),
                })
                .await;
                if let Some((prog, args)) = sys.restart.split_first() {
                    let _ = tokio::process::Command::new(prog).args(args).spawn();
                }
                true
            }
            Some(s) if s.result == "none" => false,
            Some(s) => {
                self.send(Ui::Info {
                    message: format!("The system update couldn't be installed: {}", s.message),
                })
                .await;
                false
            }
            None => {
                self.send(Ui::Info {
                    message: "The system update couldn't be installed".into(),
                })
                .await;
                false
            }
        }
    }

    /// After a restart for a system update: what happened (once).
    pub(crate) async fn system_update_result(&mut self) {
        let Some(sys) = &self.cfg.system else { return };
        let file = sys.run_dir.join(system::RESULT_FILE);
        if let Ok(text) = std::fs::read_to_string(&file) {
            let _ = std::fs::remove_file(&file);
            let message = text.trim().trim_end_matches('.').to_string();
            if !message.is_empty() {
                self.send(Ui::Info { message }).await;
            }
        }
    }

    /// Settings > Updates.
    pub(crate) async fn set_updates(&mut self, policy: &str) {
        if POLICIES.contains(&policy) {
            self.updates_policy = policy.to_string();
            self.save_settings().await;
        }
        self.show_settings().await;
    }
}
