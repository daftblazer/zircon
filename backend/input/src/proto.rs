//! The local protocol between the service and its clients (the shell, the launcher, tests):
//! JSON lines on a unix socket, one request per line, one reply per request (`{"ok":true,...}`
//! or `{"ok":false,"error":"..."}`), and, after `subscribe` or `watch`, event lines
//! (`{"event":"...",...}`) in between.
//!
//! The socket is `$ZIRCON_INPUT_SOCKET`, else `/run/zircon-input/input.sock` (the unit's
//! `RuntimeDirectory`); anyone on the console may connect (it is a single-user appliance).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::{Control, GameLayout, Global};

/// The socket's path.
pub fn socket_path() -> PathBuf {
    std::env::var_os("ZIRCON_INPUT_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/zircon-input/input.sock"))
}

/// What brand of pad it is, for the icon and for the Nintendo layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PadKind {
    Xbox,
    PlayStation,
    Nintendo,
    Other,
}

impl PadKind {
    /// From a USB vendor id, for pads SDL has no type for.
    pub fn from_vendor(vendor: u16) -> PadKind {
        match vendor {
            0x045e => PadKind::Xbox,
            0x054c => PadKind::PlayStation,
            0x057e => PadKind::Nintendo,
            // Retroid's own pads carry Nintendo's letters: A at the right, X on top.
            0x2020 => PadKind::Nintendo,
            _ => PadKind::Other,
        }
    }
}

/// One plugged-in pad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PadInfo {
    /// Player number minus one.
    pub slot: usize,
    pub name: String,
    pub kind: PadKind,
    /// Charge in percent, when the pad has a battery SDL can read.
    pub battery: Option<u8>,
    pub charging: bool,
    /// This pad drives the virtual mouse (hold Guide for a second).
    pub mouse: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// The plugged-in pads, by player.
    Pads,
    /// Everything now: `pads`, `game` (the running game's id or null), `passthrough`, `mouse`.
    Status,
    /// Like `Status`, and send me `pads`, `mouse`, `pointer` and `game` events from now on.
    Subscribe,
    /// Send me `state` events (live buttons and sticks, before any remap) of this player's pad;
    /// `null` stops them.
    Watch {
        slot: Option<usize>,
    },
    /// A game runs (`id`) or none does (`null`). The game lasts as long as this connection:
    /// when it closes the game is over, so a crashed launcher can't leave a layout on.
    /// The reply carries `passthrough`.
    Game {
        id: Option<String>,
    },
    /// One game's layout (the defaults when it has none).
    Layout {
        game: String,
    },
    SetLayout {
        game: String,
        layout: GameLayout,
    },
    ResetLayout {
        game: String,
    },
    Settings,
    SetSettings {
        settings: Global,
    },
    /// Players `a` and `b` trade pads.
    SwapPlayers {
        a: usize,
        b: usize,
    },
    /// Mouse mode of a player's pad, as holding Guide does.
    Mouse {
        slot: usize,
        on: bool,
    },
    /// The shell's quick dock is open (`open`) or closed: while it is open the game's virtual
    /// pads show nothing, as in mouse mode, so the pad drives the dock only.
    Dock {
        open: bool,
    },
    /// The output's size, so the pointer moves as fast sideways as up and down.
    Screen {
        w: u32,
        h: u32,
    },
}

/// Pushed to subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The pads changed (plugged, unplugged, swapped, battery, mouse mode).
    Pads { pads: Vec<PadInfo> },
    /// A pad entered or left mouse mode. `slot` is the pad now (or last) in it; `on` is whether
    /// any pad is in mouse mode.
    Mouse { on: bool, slot: usize },
    /// A short press of the dock button (Guide) on this player's pad.
    Dock { slot: usize },
    /// The pointer, 0.0..=1.0 across and down the screen (mouse mode only).
    Pointer { x: f32, y: f32 },
    /// The game running now, as `Game` set it.
    Game {
        id: Option<String>,
        passthrough: bool,
    },
    /// A watched pad's live state.
    State {
        slot: usize,
        buttons: Vec<Control>,
        lt: u8,
        rt: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
    },
}
