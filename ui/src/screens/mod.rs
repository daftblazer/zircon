//! The screens. Each is a small state machine (`nav`: what a key does; `view`: what it draws)
//! over the console's state ([`crate::state::Ctx`]); what the player chose leaves as an action
//! ([`Acts`]) that the app routes.

use std::collections::HashMap;
use std::time::Instant;

pub mod controls;
pub mod firstrun;
pub mod home;
pub mod keyboard;
pub mod saves;
pub mod settings;
pub mod simple;

/// The memory card as the status pill shows it: its name, its free space and, when a drive list
/// has been read, its size.
pub fn card_info(c: &crate::state::Ctx) -> Option<(&str, u64, Option<u64>)> {
    match &c.card {
        zircon_console::CardStatus::Card { name, free_bytes } => {
            let total = c
                .drives
                .iter()
                .find(|d| d.name == *name)
                .map(|d| d.size_bytes);
            Some((name.as_str(), *free_bytes, total))
        }
        zircon_console::CardStatus::None => None,
    }
}

/// The actions a key produced: (name, argument), in order.
pub type Acts = Vec<(String, String)>;

pub fn act(out: &mut Acts, name: &str, arg: &str) {
    out.push((name.to_string(), arg.to_string()));
}

/// What outlives a screen: where the player was in Settings, and a disc start under way. A screen
/// is created anew every time it is shown (coming back from Display, say), so the open page and
/// each page's focused row are kept here.
#[derive(Default)]
pub struct Memory {
    /// The open Settings page; "" is the top level.
    pub settings_page: String,
    rows: HashMap<String, usize>,
    /// When the disc's start began; the home screen sets it when A is pressed and the loading
    /// screen carries on from it (or begins it, for a disc that starts on its own), so both draw
    /// the same moment of it.
    pub start_at: Option<Instant>,
}

impl Memory {
    pub fn row(&self, page: &str) -> usize {
        self.rows.get(page).copied().unwrap_or(0)
    }

    pub fn set_row(&mut self, page: &str, row: usize) {
        self.rows.insert(page.to_string(), row);
    }

    pub fn forget(&mut self) {
        self.settings_page.clear();
        self.rows.clear();
    }
}
