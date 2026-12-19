//! Waiting for a game's first window (a game without the SDK sends no `ready`).
//!
//! The frontend and the game share the compositor's X display (gamescope's or cage's Xwayland;
//! Wine and most PC games are X11). The game is ready when it maps a top-level window the
//! frontend didn't already have: not one that existed before the launch, not a tiny helper
//! window, not one owned by the frontend's own process. A new window mapped tiny counts once it
//! is resized to a real size.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::session::SessionMsg;

/// After this long without a window the game counts as ready anyway.
pub const FALLBACK: Duration = Duration::from_secs(180);
/// Windows smaller than this (either way) are helpers (Wine's, SDL's input window), not the game.
const MIN_SIZE: u16 = 64;
const POLL: Duration = Duration::from_millis(50);

/// A connection to the X display with the windows that exist already noted, taken before the
/// game starts.
pub(crate) struct Watcher {
    conn: RustConnection,
    root: Window,
    before: HashSet<Window>,
    pid_atom: u32,
}

impl Watcher {
    /// `None` without an X display (the game then counts as ready at once).
    pub(crate) fn connect() -> Option<Watcher> {
        std::env::var_os("DISPLAY")?;
        let (conn, screen) = RustConnection::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY),
        )
        .ok()?
        .check()
        .ok()?;
        let before = conn
            .query_tree(root)
            .ok()?
            .reply()
            .ok()?
            .children
            .into_iter()
            .collect();
        let pid_atom = conn
            .intern_atom(false, b"_NET_WM_PID")
            .ok()?
            .reply()
            .ok()?
            .atom;
        Some(Watcher {
            conn,
            root,
            before,
            pid_atom,
        })
    }

    fn is_the_game(&self, w: Window) -> bool {
        let Some(geo) = self.conn.get_geometry(w).ok().and_then(|c| c.reply().ok()) else {
            return false;
        };
        if geo.width < MIN_SIZE || geo.height < MIN_SIZE {
            return false;
        }
        let pid = self
            .conn
            .get_property(false, w, self.pid_atom, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut v| v.next()));
        pid != Some(std::process::id())
    }

    /// Waits on a thread of its own and sends `ready` when the game's window maps, or after
    /// `FALLBACK`, but not once the game is gone (`pid`'s group) or the session was dropped.
    pub(crate) fn run(
        self,
        pid: i32,
        tx: mpsc::UnboundedSender<SessionMsg>,
        ready: fn() -> SessionMsg,
    ) {
        let spawned = std::thread::Builder::new()
            .name("window-watch".into())
            .spawn(move || {
                let deadline = Instant::now() + FALLBACK;
                // New windows mapped while still too small: some games (The Sims 2) map theirs
                // at 1x1 and resize it right after, so a resize gets a second look.
                let mut small = HashSet::new();
                loop {
                    if tx.is_closed() || !group_alive(pid) {
                        return;
                    }
                    match self.conn.poll_for_event() {
                        Ok(Some(Event::MapNotify(e)))
                            if e.event == self.root
                                && !e.override_redirect
                                && !self.before.contains(&e.window) =>
                        {
                            if self.is_the_game(e.window) {
                                break;
                            }
                            small.insert(e.window);
                            continue;
                        }
                        Ok(Some(Event::ConfigureNotify(e)))
                            if e.event == self.root
                                && small.contains(&e.window)
                                && e.width >= MIN_SIZE
                                && e.height >= MIN_SIZE
                                && self.is_the_game(e.window) =>
                        {
                            break;
                        }
                        Ok(Some(Event::UnmapNotify(e))) if e.event == self.root => {
                            small.remove(&e.window);
                            continue;
                        }
                        Ok(Some(_)) => continue,
                        Ok(None) => {}
                        // The display went away: nothing more to wait for.
                        Err(_) => break,
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(POLL);
                }
                let _ = tx.send(ready());
            });
        let _ = spawned;
    }
}

fn group_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the group exists.
    let alive = unsafe { libc::kill(-pid, 0) == 0 || libc::kill(pid, 0) == 0 };
    alive || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}
