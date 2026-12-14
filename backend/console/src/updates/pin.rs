//! The update PIN's questions: before a system update or remote debugging (after their yes), and
//! in Settings to set, change or turn off the PIN. See "The update PIN" in
//! `docs/repository-format.md`.

use crate::pin;
use crate::{Console, Ui};

/// What the open PIN question is for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Task {
    kind: Kind,
    /// Wrong PINs so far.
    wrong: u8,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// The PIN that guards the open update question (`Console::flow` waits for it).
    Gate,
    /// The current PIN, before changing it (`true`) or turning it off.
    Current { change: bool },
    /// The new PIN.
    New,
    /// The new PIN again, to match the first.
    Confirm(String),
}

impl Task {
    pub(crate) fn new_pin() -> Task {
        Task {
            kind: Kind::New,
            wrong: 0,
        }
    }

    pub(crate) fn current(change: bool) -> Task {
        Task {
            kind: Kind::Current { change },
            wrong: 0,
        }
    }

    /// The question guards an open update question.
    pub(super) fn gates_flow(&self) -> bool {
        self.kind == Kind::Gate
    }

    /// A wrong PIN was given: `true` when it was the last try.
    fn miss(&mut self) -> bool {
        self.wrong += 1;
        self.wrong >= pin::MAX_TRIES
    }

    fn title(&self) -> &'static str {
        match self.kind {
            Kind::Gate => "Enter the update PIN",
            Kind::Current { .. } => "Enter the current PIN",
            Kind::New => "Choose a new PIN",
            Kind::Confirm(_) => "Enter the new PIN again",
        }
    }
}

impl Console {
    async fn send_pin_ask(&self, notice: &str) {
        let Some(task) = &self.pin else { return };
        self.send(Ui::PinAsk {
            title: task.title().into(),
            notice: notice.into(),
        })
        .await;
    }

    /// The open update question was answered yes; ask for the PIN before acting on it.
    pub(super) async fn ask_gate_pin(&mut self) {
        self.pin = Some(Task {
            kind: Kind::Gate,
            wrong: 0,
        });
        self.send_pin_ask("").await;
    }

    /// Settings > Update PIN: start setting, changing or turning off.
    pub(crate) async fn pin_start(&mut self, task: Task) {
        if self.pin.is_some() || self.flow.is_some() {
            return;
        }
        // Set only while there is none; change and turn off only while there is one.
        if (task.kind == Kind::New) == self.update_pin.is_some() {
            return self.show_settings().await;
        }
        self.pin = Some(task);
        self.send_pin_ask("").await;
    }

    /// A PIN question asked from Settings is over: back to Settings.
    async fn settings_pin_done(&mut self) {
        self.send(Ui::PinClosed).await;
        self.show_settings().await;
    }

    /// B on a PIN question: a "Not now" for an update question, back to Settings otherwise.
    pub(crate) async fn pin_cancel(&mut self) {
        let Some(task) = self.pin.take() else { return };
        self.pin_ended(task).await;
    }

    /// The PIN question is over without the PIN: end the update question as a "Not now", or go
    /// back to Settings.
    async fn pin_ended(&mut self, task: Task) {
        if task.gates_flow() {
            if let Some(flow) = self.flow.take() {
                self.answer_flow(flow, false).await;
            }
        } else {
            self.settings_pin_done().await;
        }
    }

    pub(crate) async fn pin_entered(&mut self, digits: &str) {
        let Some(mut task) = self.pin.take() else {
            return;
        };
        match task.kind.clone() {
            Kind::Gate | Kind::Current { .. } => {
                let right = self
                    .update_pin
                    .as_deref()
                    .is_some_and(|stored| pin::check(stored, digits));
                if !right {
                    if task.miss() {
                        self.send(Ui::Info {
                            message: "Wrong PIN three times".into(),
                        })
                        .await;
                        return self.pin_ended(task).await;
                    }
                    self.pin = Some(task);
                    return self.send_pin_ask("Wrong PIN").await;
                }
                match task.kind {
                    Kind::Gate => {
                        if let Some(flow) = self.flow.take() {
                            self.answer_flow(flow, true).await;
                        }
                    }
                    Kind::Current { change: true } => {
                        self.pin = Some(Task::new_pin());
                        self.send_pin_ask("").await;
                    }
                    _ => {
                        self.update_pin = None;
                        self.save_settings().await;
                        self.send(Ui::Info {
                            message: "The update PIN is off".into(),
                        })
                        .await;
                        self.settings_pin_done().await;
                    }
                }
            }
            Kind::New => {
                if !pin::is_valid(digits) {
                    self.pin = Some(task);
                    return self.send_pin_ask("A PIN is four digits").await;
                }
                task.kind = Kind::Confirm(digits.to_string());
                self.pin = Some(task);
                self.send_pin_ask("").await;
            }
            Kind::Confirm(first) => {
                if digits != first {
                    self.pin = Some(Task::new_pin());
                    return self.send_pin_ask("The PINs didn't match").await;
                }
                let message = match pin::make(digits) {
                    Some(stored) => {
                        self.update_pin = Some(stored);
                        self.save_settings().await;
                        "The update PIN is on"
                    }
                    None => "The update PIN couldn't be set",
                };
                self.send(Ui::Info {
                    message: message.into(),
                })
                .await;
                self.settings_pin_done().await;
            }
        }
    }
}
