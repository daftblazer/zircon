//! The console's side of Settings > Display and Settings > Sound: what the screens show, what
//! the player's choices do, and the display trial's countdown (the pure parts are in
//! [`display`] and [`sound`]).

use std::time::Duration;

use tokio::time::Instant;

use super::{Console, Ui, display, sound, speakers};

impl Console {
    // ---- display ----

    /// At start-up: decides what a pending display trial needs (see [`display::startup_action`]).
    /// Runs before any medium is looked at, so a disc that is in doesn't start under the question.
    pub(crate) async fn begin_display_trial(&mut self) {
        let dir = self.cfg.data_dir.clone();
        let Some(mut trial) = display::load_trial(&dir) else {
            return;
        };
        match display::startup_action(Some(&trial), &display::load_setting(&dir)) {
            display::StartupAction::Nothing => {}
            display::StartupAction::Ask => {
                trial.starts += 1;
                if let Err(e) = display::save_trial(&dir, &trial) {
                    // Without the count a restart couldn't tell it was asked: go back now.
                    self.log(format!("display trial can't be stored: {e}"))
                        .await;
                    return self.revert_display(&trial, "").await;
                }
                self.display_deadline =
                    Some(Instant::now() + Duration::from_secs(display::KEEP_SECONDS.into()));
            }
            display::StartupAction::Revert(note) => self.revert_display(&trial, note).await,
        }
    }

    /// Once the first screen is up: the question for a mode on trial, or the line a revert left.
    pub(crate) async fn show_display_trial(&mut self) {
        if let Some(note) = display::take_notice(&self.cfg.data_dir) {
            self.send(Ui::Info { message: note }).await;
        }
        if self.display_deadline.is_some() {
            self.send_display_keep().await;
        }
    }

    async fn send_display_keep(&self) {
        let Some(deadline) = self.display_deadline else {
            return;
        };
        let setting = display::load_trial(&self.cfg.data_dir)
            .map(|t| t.trial)
            .unwrap_or_else(|| display::load_setting(&self.cfg.data_dir));
        let left = deadline.saturating_duration_since(Instant::now());
        self.send(Ui::DisplayKeep {
            seconds: left.as_secs_f64().ceil() as u32,
            setting,
        })
        .await;
    }

    /// When the countdown next changes its whole-second number (or ends): an absolute time, so a
    /// busy console can't postpone the revert by keeping the loop from being idle.
    pub(crate) fn display_wake(&self) -> Option<Instant> {
        let deadline = self.display_deadline?;
        let left = deadline.saturating_duration_since(Instant::now());
        let shown = left.as_secs_f64().ceil() as u64;
        Some(deadline - Duration::from_secs(shown.saturating_sub(1)))
    }

    /// A second of the countdown passed; at zero the previous mode comes back.
    pub(crate) async fn display_tick(&mut self) {
        let Some(deadline) = self.display_deadline else {
            return;
        };
        if Instant::now() < deadline {
            return self.send_display_keep().await;
        }
        self.display_deadline = None;
        match display::load_trial(&self.cfg.data_dir) {
            Some(t) => {
                self.revert_display(
                    &t,
                    "The display mode wasn't confirmed, so the previous one is back",
                )
                .await
            }
            None => self.send(self.insert_screen()).await,
        }
    }

    /// The player's answer to "Keep this display mode?".
    pub(crate) async fn display_answer(&mut self, keep: bool) {
        if self.display_deadline.take().is_none() {
            return;
        }
        let dir = self.cfg.data_dir.clone();
        match (keep, display::load_trial(&dir)) {
            (true, _) | (false, None) => {
                display::clear_trial(&dir);
                self.send(Ui::Info {
                    message: "Display mode kept".into(),
                })
                .await;
                self.send(self.insert_screen()).await;
            }
            (false, Some(t)) => self.revert_display(&t, "").await,
        }
    }

    /// Goes back to the previous setting and restarts the session so it takes effect.
    async fn revert_display(&mut self, trial: &display::Trial, note: &str) {
        self.display_deadline = None;
        if let Err(e) = display::revert(&self.cfg.data_dir, trial, note) {
            self.log(format!("display can't be reverted: {e}")).await;
            display::clear_trial(&self.cfg.data_dir);
        }
        self.restart_session().await;
    }

    /// A new display mode only takes effect when gamescope starts: the shell exits and
    /// `zircon-session.service` (Restart=always) starts everything again. Where the session
    /// can't be restarted (the UI walk) the restart is pretended, the console starts over from here.
    async fn restart_session(&mut self) {
        if self.cfg.display.simulate_restart {
            Box::pin(self.begin_display_trial()).await;
            self.show_display_trial().await;
            if self.display_deadline.is_none() {
                self.send(self.insert_screen()).await;
            }
        } else {
            self.send(Ui::RestartSession).await;
        }
    }

    async fn log(&self, message: String) {
        self.send(Ui::Log { message }).await;
    }

    /// The modes the display offers (read off the kernel without blocking the console).
    async fn display_modes(&self) -> Vec<display::Mode> {
        let setup = self.cfg.display.clone();
        tokio::task::spawn_blocking(move || setup.modes())
            .await
            .unwrap_or_default()
    }

    pub(crate) async fn show_display(&mut self) {
        let modes = self.display_modes().await;
        self.send(Ui::Display {
            modes,
            setting: display::load_setting(&self.cfg.data_dir),
            can_change: self.game.is_none(),
        })
        .await;
    }

    /// Settings > Display > Apply.
    pub(crate) async fn apply_display(&mut self, mode: Option<display::Mode>, vrr: bool) {
        let dir = self.cfg.data_dir.clone();
        let notice = |m: &str| Ui::Info { message: m.into() };
        if self.game.is_some() {
            self.send(notice(
                "The display can only be changed when no game is running",
            ))
            .await;
            return self.show_display().await;
        }
        let requested = display::Setting { mode, vrr };
        let current = display::load_setting(&dir);
        if requested == current {
            self.send(notice("That's the display setting already"))
                .await;
            return self.show_display().await;
        }
        if let Some(m) = mode
            && !self.display_modes().await.contains(&m)
        {
            self.send(notice("The display doesn't offer that mode"))
                .await;
            return self.show_display().await;
        }
        let trial = display::Trial {
            previous: current,
            trial: requested,
            starts: 0,
        };
        if let Err(e) =
            display::save_trial(&dir, &trial).and_then(|_| display::save_setting(&dir, &requested))
        {
            display::clear_trial(&dir);
            self.send(notice(&format!(
                "The display setting couldn't be stored: {e}"
            )))
            .await;
            return self.show_display().await;
        }
        self.restart_session().await;
    }

    // ---- sound ----

    pub(crate) async fn show_sound(&mut self) {
        let out = self.cfg.sound.output().await;
        self.send(Ui::Sound {
            volume: out.volume.map(|v| v.0),
            muted: out.volume.is_some_and(|v| v.1),
            channels: out
                .choices
                .iter()
                .map(|(c, _)| sound::ChannelChoice {
                    id: c.id().into(),
                    label: c.label().into(),
                })
                .collect(),
            channel: out.current.map(|c| c.id().to_string()),
        })
        .await;
    }

    /// Settings > Sound > Volume: applied at once and remembered.
    pub(crate) async fn set_volume(&mut self, percent: u8) {
        let percent = sound::snap_volume(percent);
        if self.cfg.sound.set_volume(percent).await.is_some() {
            self.volume = Some(percent);
            self.save_settings().await;
        }
        self.show_sound().await;
    }

    /// Settings > Sound > Channels: switches the HDMI output's profile and remembers it.
    pub(crate) async fn set_channels(&mut self, id: &str) {
        self.stop_speaker_test().await;
        if let Some(c) = sound::Channels::from_id(id) {
            if self.cfg.sound.set_channels(c).await {
                self.channels = Some(c.id().into());
                self.save_settings().await;
                // The switch rebuilds the output: wait for it, so the screen never reads "no
                // output" in between, and give it the volume again (now and once it settles).
                self.cfg.sound.output_back().await;
                let v = self.volume.unwrap_or(sound::HDMI_DEFAULT_VOLUME);
                self.cfg.sound.set_volume(v).await;
                tokio::spawn(self.cfg.sound.clone().reapply_volume(v));
            } else {
                self.send(Ui::Info {
                    message: format!("This output can't do {}", c.label()),
                })
                .await;
            }
        }
        self.show_sound().await;
    }

    /// Settings > Sound > Test speakers: a sound from each speaker of the setup in use.
    pub(crate) async fn test_speakers(&mut self, on: bool) {
        self.stop_speaker_test().await;
        if on {
            // An output that isn't HDMI has no setup to read: left and right.
            let channels = self.cfg.sound.output().await.current;
            self.speaker_test = Some(speakers::SpeakerTest::start(
                self.cfg.sound.pw_cat.clone(),
                self.cfg.run_dir.join("speaker-test.wav"),
                channels.unwrap_or(sound::Channels::Stereo),
                self.ui.clone(),
            ));
        }
    }

    async fn stop_speaker_test(&mut self) {
        if let Some(test) = self.speaker_test.take() {
            test.stop().await;
            self.send(Ui::SpeakerTest { speaker: None }).await;
        }
    }

    /// At start-up: the remembered volume and channels, applied in the background once PipeWire
    /// is up (WirePlumber may have restored them already; this makes sure).
    pub(crate) fn restore_sound(&self) {
        let setup = self.cfg.sound.clone();
        let channels = self.channels.as_deref().and_then(sound::Channels::from_id);
        tokio::spawn(setup.restore(self.volume, channels));
    }
}
