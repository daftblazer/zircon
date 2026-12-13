//! The UI's link to `zircon-input` (its protocol is `zircon_input::proto`): events from the
//! service become JSON for the UI, requests from the UI go through as they are. The service may be
//! missing or restarting; the link waits for it and says when it is up.
//!
//! Also here: the overlay window's gamescope mark (`mark_overlay`) and, for the UI walker, a
//! stand-in service ([`fake`]) so the Controllers screens have pads to show.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use zircon_input::client::{self, Events, Sender};
use zircon_input::proto::Request;

/// How often a missing service is looked for.
const RETRY: Duration = Duration::from_secs(1);

/// The sending half of the live connection, for `Watch` requests from the UI.
static SENDER: Mutex<Option<Sender>> = Mutex::new(None);
/// The player being watched now (sent again after a reconnect).
static WATCHING: Mutex<Option<usize>> = Mutex::new(None);
/// Walker mode: nothing talks to a real service.
static FAKE: Mutex<Option<fake::Fake>> = Mutex::new(None);

/// Starts the link thread. `emit` gets every event as one JSON text on that thread. With `fake`
/// (the UI walker), a stand-in service answers instead of the real one.
pub fn spawn(emit: impl Fn(String) + Send + 'static, fake: bool) {
    *FAKE.lock().expect("fake lock") = fake.then(fake::Fake::new);
    if fake {
        emit(json!({"event": "link", "up": true}).to_string());
        return;
    }
    std::thread::Builder::new()
        .name("input-link".into())
        .spawn(move || run(emit))
        .expect("starting the input link thread");
}

fn run(emit: impl Fn(String)) {
    loop {
        if let Ok(mut events) = Events::connect(&[Request::Subscribe]) {
            if let Ok(sender) = events.sender() {
                *SENDER.lock().expect("sender lock") = Some(sender);
            }
            if let Some(slot) = *WATCHING.lock().expect("watch lock") {
                let _ = events.send(&Request::Watch { slot: Some(slot) });
            }
            emit(json!({"event": "link", "up": true}).to_string());
            while let Ok(e) = events.recv() {
                emit(serde_json::to_string(&e).unwrap_or_default());
            }
            *SENDER.lock().expect("sender lock") = None;
            emit(json!({"event": "link", "up": false}).to_string());
        }
        std::thread::sleep(RETRY);
    }
}

/// One request (JSON as `zircon_input::proto::Request` writes it); the reply as JSON text.
pub fn request(json_text: &str) -> String {
    let reply = match serde_json::from_str::<Request>(json_text) {
        Err(e) => json!({"ok": false, "error": e.to_string()}),
        Ok(req) => {
            if let Some(f) = FAKE.lock().expect("fake lock").as_mut() {
                f.request(req)
            } else {
                match client::request(&req) {
                    Ok(v) => v,
                    Err(e) => json!({"ok": false, "error": e.to_string()}),
                }
            }
        }
    };
    reply.to_string()
}

/// Live state of one player's pad (`None`: stop).
pub fn watch(slot: Option<usize>) {
    *WATCHING.lock().expect("watch lock") = slot;
    if FAKE.lock().expect("fake lock").is_some() {
        return;
    }
    if let Some(s) = SENDER.lock().expect("sender lock").as_mut() {
        let _ = s.send(&Request::Watch { slot });
    }
}

/// `external` when the overlay can be a gamescope external overlay (UI and game share
/// gamescope's X display), else `window` (a plain window over the screen, shown only while
/// something is drawn: under cage the game's frame is not visible meanwhile).
pub fn overlay_mode() -> &'static str {
    // For tests (and a way out): `ZIRCON_OVERLAY_MODE=window|external`.
    match std::env::var("ZIRCON_OVERLAY_MODE").as_deref() {
        Ok("window") => return "window",
        Ok("external") => return "external",
        _ => {}
    }
    // (The UI must also run on X11: `main` makes it so when this says `external`.)
    if under_gamescope() && std::env::var_os("DISPLAY").is_some() {
        "external"
    } else {
        "window"
    }
}

/// Whether the UI runs inside gamescope. Gamescope 3.17 no longer exports
/// `GAMESCOPE_WAYLAND_DISPLAY` to its child, but it still sets `GAMESCOPE_LIMITER_FILE`.
pub fn under_gamescope() -> bool {
    std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some()
        || std::env::var_os("GAMESCOPE_LIMITER_FILE").is_some()
}

/// The window property gamescope reads a window's opacity from.
const OPACITY: &[u8] = b"_NET_WM_WINDOW_OPACITY";
/// The X window [`mark_overlay`] marked (0: none).
static OVERLAY_WINDOW: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Tells gamescope whether the overlay window is a layer of the picture, through its opacity
/// (full or none), as Steam does with its own overlay. A full-screen layer with nothing in it is
/// not free: at 4K it is a second plane for the graphics card to scan out, and on the first real
/// TV the screen stayed black with it (2026-12-11, RX 9070 XT, 3840x2160). `false` when it could
/// not be set.
pub fn show_overlay(shown: bool) -> bool {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    let w = OVERLAY_WINDOW.load(std::sync::atomic::Ordering::Relaxed);
    if w == 0 {
        return false;
    }
    let Ok((conn, _)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(opacity) = conn
        .intern_atom(false, OPACITY)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom)
    else {
        return false;
    };
    let value = if shown { u32::MAX } else { 0 };
    let ok = conn
        .change_property32(PropMode::REPLACE, w, opacity, AtomEnum::CARDINAL, &[value])
        .is_ok();
    // A round trip: the server has handled the change before the connection closes.
    ok && conn.get_input_focus().is_ok_and(|c| c.reply().is_ok())
}

/// Keeps the window titled `title` (the shell's own) on the screen while a game's first window
/// comes up, or lets go of it. gamescope shows the newest window as soon as it is mapped: a Wine
/// game's is an empty frame for a second or two before the game draws. Held, the shell's window is
/// the only one of gamescope's base-layer app (`GAMESCOPECTRL_BASELAYER_APPID`, how Steam keeps its
/// own screen up over a starting game), so it stays; let go, both marks are removed and gamescope
/// picks as it always did. `false` when it could not be set.
pub fn hold_screen(title: &str, hold: bool) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode, Window};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    /// Any id no game has: gamescope only compares it with the base-layer list.
    const SHELL_APP: u32 = 769;
    let Ok((conn, screen)) = RustConnection::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen].root;
    let atom = |name: &[u8]| {
        conn.intern_atom(false, name)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
    };
    let (Some(app), Some(base), Some(utf8), Some(net_name)) = (
        atom(b"STEAM_GAME"),
        atom(b"GAMESCOPECTRL_BASELAYER_APPID"),
        atom(b"UTF8_STRING"),
        atom(b"_NET_WM_NAME"),
    ) else {
        return false;
    };
    let mut todo: Vec<Window> = vec![root];
    let mut found = false;
    while let Some(w) = todo.pop() {
        if w != root
            && let Some(p) = conn
                .get_property(false, w, net_name, utf8, 0, 64)
                .ok()
                .and_then(|c| c.reply().ok())
            && p.value == title.as_bytes()
        {
            found = true;
            let _ = if hold {
                conn.change_property32(PropMode::REPLACE, w, app, AtomEnum::CARDINAL, &[SHELL_APP])
            } else {
                conn.delete_property(w, app)
            };
        }
        if let Some(tree) = conn.query_tree(w).ok().and_then(|c| c.reply().ok()) {
            todo.extend(tree.children);
        }
    }
    let _ = if hold && found {
        conn.change_property32(
            PropMode::REPLACE,
            root,
            base,
            AtomEnum::CARDINAL,
            &[SHELL_APP],
        )
    } else {
        conn.delete_property(root, base)
    };
    // A round trip: the server has handled the changes before the connection closes.
    found && conn.get_input_focus().is_ok_and(|c| c.reply().is_ok())
}

/// Marks the X window titled `title` as gamescope's overlay, `STEAM_OVERLAY`, the layer Steam's
/// quick access menu uses (the property is read when the window is mapped: unmap and map it again
/// afterwards). `false` when there is no such window. Not `GAMESCOPE_EXTERNAL_OVERLAY`: gamescope
/// shows one external overlay, the most opaque, so any other tool's overlay could hide ours. The
/// overlay layer is drawn over the external one and, without `STEAM_INPUT_FOCUS`, leaves the focus
/// with the game.
pub fn mark_overlay(title: &str) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode, Window};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    let Ok((conn, screen)) = RustConnection::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen].root;
    let atom = |name: &[u8]| {
        conn.intern_atom(false, name)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
    };
    let (Some(overlay), Some(utf8), Some(net_name)) = (
        atom(b"STEAM_OVERLAY"),
        atom(b"UTF8_STRING"),
        atom(b"_NET_WM_NAME"),
    ) else {
        return false;
    };
    let mut todo: Vec<Window> = vec![root];
    let mut found = false;
    while let Some(w) = todo.pop() {
        if w != root
            && let Some(p) = conn
                .get_property(false, w, net_name, utf8, 0, 64)
                .ok()
                .and_then(|c| c.reply().ok())
            && p.value == title.as_bytes()
        {
            let _ = conn.change_property32(PropMode::REPLACE, w, overlay, AtomEnum::CARDINAL, &[1]);
            // Nothing to draw yet: not a layer (see `show_overlay`).
            if let Some(opacity) = atom(OPACITY) {
                let _ =
                    conn.change_property32(PropMode::REPLACE, w, opacity, AtomEnum::CARDINAL, &[0]);
            }
            OVERLAY_WINDOW.store(w, std::sync::atomic::Ordering::Relaxed);
            found = true;
        }
        if let Some(tree) = conn.query_tree(w).ok().and_then(|c| c.reply().ok()) {
            todo.extend(tree.children);
        }
    }
    let _ = conn.flush();
    // Make sure the server has handled the change before the caller maps the window again.
    let _ = conn.get_input_focus().map(|c| c.reply());
    found
}

/// A stand-in for the service, for the UI walker: three pads, settings and layouts kept in memory,
/// a game running, and a live state for the test view.
mod fake {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};
    use zircon_input::layout::{GameLayout, Global};
    use zircon_input::proto::{PadInfo, PadKind, Request};

    pub struct Fake {
        pads: Vec<PadInfo>,
        settings: Global,
        layouts: BTreeMap<String, GameLayout>,
    }

    impl Fake {
        pub fn new() -> Fake {
            let pad = |slot, name: &str, kind, battery, charging| PadInfo {
                slot,
                name: name.into(),
                kind,
                battery,
                charging,
                mouse: false,
            };
            Fake {
                pads: vec![
                    pad(
                        0,
                        "Xbox Wireless Controller",
                        PadKind::Xbox,
                        Some(80),
                        false,
                    ),
                    pad(
                        1,
                        "DualSense Wireless Controller",
                        PadKind::PlayStation,
                        Some(35),
                        true,
                    ),
                    pad(2, "Pro Controller", PadKind::Nintendo, None, false),
                ],
                settings: Global::default(),
                layouts: BTreeMap::new(),
            }
        }

        pub fn request(&mut self, req: Request) -> Value {
            match req {
                Request::Pads => json!({"ok": true, "pads": self.pads}),
                Request::Status | Request::Subscribe => json!({
                    "ok": true, "pads": self.pads, "game": "walk:game",
                    "passthrough": false, "mouse": false,
                }),
                Request::Settings => json!({"ok": true, "settings": self.settings}),
                Request::SetSettings { settings } => {
                    self.settings = settings;
                    json!({"ok": true})
                }
                Request::Layout { game } => json!({
                    "ok": true,
                    "layout": self.layouts.get(&game).cloned().unwrap_or_default(),
                }),
                Request::SetLayout { game, layout } => {
                    self.layouts.insert(game, layout);
                    json!({"ok": true})
                }
                Request::ResetLayout { game } => {
                    self.layouts.remove(&game);
                    json!({"ok": true})
                }
                Request::SwapPlayers { a, b } => {
                    if a < self.pads.len() && b < self.pads.len() && a != b {
                        self.pads.swap(a, b);
                        self.pads[a].slot = a;
                        self.pads[b].slot = b;
                    }
                    json!({"ok": true})
                }
                _ => json!({"ok": true}),
            }
        }
    }
}
