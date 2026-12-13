//! Quitting a game without the SDK the way SteamOS does ("Exit game" in Steam's `CProcessKill`,
//! processkill.cpp): a polite window close, then signals of growing force, each step ending as
//! soon as every process of the game is gone.
//!
//! The steps are a small state machine ([`Escalation`]) that knows nothing of processes or X: the
//! session feeds it the time and whether the game is gone, and does what it asks. That keeps the
//! timing testable without a game.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window};
use x11rb::rust_connection::RustConnection;

/// How long a game gets to react to its windows being asked to close. Steam's `CProcessKill`
/// waits 2000 ms after the `WM_DELETE_WINDOW` messages.
pub const CLOSE_WAIT: Duration = Duration::from_millis(2000);
/// How long after `SIGINT` (`CProcessKill`: 1000 ms).
pub const INT_WAIT: Duration = Duration::from_millis(1000);
/// How long after `SIGTERM` (`CProcessKill`: 1000 ms).
pub const TERM_WAIT: Duration = Duration::from_millis(1000);
/// How long after `SIGKILL` the processes get to disappear before the session gives up waiting.
pub const KILL_WAIT: Duration = Duration::from_secs(5);

/// What the session does at the start of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Ask every top-level window of the game to close (`WM_DELETE_WINDOW`).
    CloseWindows,
    /// Send this signal to every process of the game.
    Signal(&'static str, i32),
    /// Nothing: the game was already asked to quit (the console protocol's `quit`).
    Wait,
}

#[derive(Debug, Clone, Copy)]
pub struct Step {
    pub action: Action,
    pub wait: Duration,
}

/// A game without the SDK (Linux or Windows): `CProcessKill`'s steps.
pub const PLAIN_STEPS: &[Step] = &[
    Step {
        action: Action::CloseWindows,
        wait: CLOSE_WAIT,
    },
    Step {
        action: Action::Signal("SIGINT", libc::SIGINT),
        wait: INT_WAIT,
    },
    Step {
        action: Action::Signal("SIGTERM", libc::SIGTERM),
        wait: TERM_WAIT,
    },
    Step {
        action: Action::Signal("SIGKILL", libc::SIGKILL),
        wait: KILL_WAIT,
    },
];

/// What the console protocol (`console-protocol.md`) says to do with a game that doesn't exit
/// after `quit`: `SIGTERM` after `after`, `SIGKILL` `term_wait` later.
pub fn protocol_steps(after: Duration, term_wait: Duration) -> [Step; 3] {
    [
        Step {
            action: Action::Wait,
            wait: after,
        },
        Step {
            action: Action::Signal("SIGTERM", libc::SIGTERM),
            wait: term_wait,
        },
        Step {
            action: Action::Signal("SIGKILL", libc::SIGKILL),
            wait: KILL_WAIT,
        },
    ]
}

/// What [`Escalation::poll`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    /// Do this now, then keep polling.
    Do(Action),
    /// Keep waiting.
    Wait,
    /// Finished: the game is gone, or the steps ran out. Holds the strongest signal sent (`None`:
    /// the game left on its own or at the window close).
    Done(Option<&'static str>),
}

/// The steps of one quit, in progress.
pub struct Escalation<'a> {
    steps: &'a [Step],
    next: usize,
    deadline: Option<Instant>,
    sent: Option<&'static str>,
}

impl<'a> Escalation<'a> {
    pub fn new(steps: &'a [Step]) -> Self {
        Escalation {
            steps,
            next: 0,
            deadline: None,
            sent: None,
        }
    }

    /// The next thing to do at `now`, given whether every process of the game is gone.
    ///
    /// `skip_wait` says the step just started achieved nothing to wait for (no window was asked to
    /// close), so its wait is dropped.
    pub fn poll(&mut self, now: Instant, gone: bool) -> Poll {
        if gone {
            return Poll::Done(self.sent);
        }
        if let Some(deadline) = self.deadline
            && now < deadline
        {
            return Poll::Wait;
        }
        let Some(step) = self.steps.get(self.next) else {
            return Poll::Done(self.sent);
        };
        self.next += 1;
        self.deadline = Some(now + step.wait);
        if let Action::Signal(name, _) = step.action {
            self.sent = Some(name);
        }
        Poll::Do(step.action)
    }

    /// Ends the wait of the step just started (nothing was asked to close).
    pub fn skip_wait(&mut self) {
        self.deadline = None;
    }
}

/// Sends `WM_DELETE_WINDOW` to every top-level window on `display` (the process's `DISPLAY`
/// when `None`) whose `_NET_WM_PID` is one of `pids`. Returns how many windows were asked; 0
/// without an X display. This is what a click on a window's close button does: Wine turns it into
/// `WM_CLOSE`, SDL into a quit event.
pub fn close_windows(display: Option<&str>, pids: &[i32]) -> usize {
    if pids.is_empty() {
        return 0;
    }
    let Ok((conn, screen)) = RustConnection::connect(display) else {
        return 0;
    };
    close_windows_on(&conn, screen, pids).unwrap_or(0)
}

fn close_windows_on(
    conn: &RustConnection,
    screen: usize,
    pids: &[i32],
) -> Result<usize, Box<dyn std::error::Error>> {
    let root = conn.setup().roots.get(screen).ok_or("no screen")?.root;
    let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(conn.intern_atom(false, name)?.reply()?.atom)
    };
    let (pid_atom, protocols, delete) = (
        atom(b"_NET_WM_PID")?,
        atom(b"WM_PROTOCOLS")?,
        atom(b"WM_DELETE_WINDOW")?,
    );
    let mut asked = 0;
    for w in conn.query_tree(root)?.reply()?.children {
        if window_pid(conn, w, pid_atom).is_some_and(|p| pids.contains(&p)) {
            let event = ClientMessageEvent::new(32, w, protocols, [delete, 0, 0, 0, 0]);
            conn.send_event(false, w, EventMask::NO_EVENT, event)?;
            asked += 1;
        }
    }
    // A round trip: the server has handled every message before this connection closes.
    conn.get_input_focus()?.reply()?;
    Ok(asked)
}

fn window_pid(conn: &RustConnection, w: Window, pid_atom: u32) -> Option<i32> {
    let reply = conn
        .get_property(false, w, pid_atom, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    reply.value32()?.next().map(|p| p as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives the machine on a clock of our own: `gone_at` is when the game disappears.
    fn run(
        steps: &[Step],
        gone_at: Option<Duration>,
        ignore_close: bool,
    ) -> (Vec<Action>, Option<&'static str>, Duration) {
        let t0 = Instant::now();
        let mut e = Escalation::new(steps);
        let mut done = Vec::new();
        let mut at = Duration::ZERO;
        let mut killed_at = None;
        loop {
            let gone = gone_at.is_some_and(|g| at >= g) || killed_at.is_some();
            match e.poll(t0 + at, gone) {
                Poll::Do(a) => {
                    if let Action::Signal(_, libc::SIGKILL) = a {
                        killed_at = Some(at);
                    }
                    let _ = ignore_close;
                    done.push(a);
                }
                Poll::Wait => at += Duration::from_millis(50),
                Poll::Done(sig) => return (done, sig, at),
            }
        }
    }

    #[test]
    fn a_game_that_leaves_at_the_window_close_needs_no_signal() {
        let (done, sig, _) = run(PLAIN_STEPS, Some(Duration::from_millis(300)), false);
        assert_eq!(done, vec![Action::CloseWindows]);
        assert_eq!(sig, None);
    }

    #[test]
    fn each_step_waits_its_time_before_the_next_signal() {
        // Leaves 100 ms after SIGINT: SIGINT is the strongest signal sent, at 2 s.
        let (done, sig, _) = run(PLAIN_STEPS, Some(Duration::from_millis(2100)), false);
        assert_eq!(done.len(), 2);
        assert_eq!(sig, Some("SIGINT"));
        // Leaves 100 ms after SIGTERM (at 3 s).
        let (_, sig, _) = run(PLAIN_STEPS, Some(Duration::from_millis(3100)), false);
        assert_eq!(sig, Some("SIGTERM"));
        // Never leaves of itself: SIGKILL at 4 s.
        let (done, sig, at) = run(PLAIN_STEPS, None, false);
        assert_eq!(done.len(), 4);
        assert_eq!(sig, Some("SIGKILL"));
        assert!(
            at >= Duration::from_secs(4) && at < Duration::from_millis(4200),
            "{at:?}"
        );
    }

    #[test]
    fn skipping_the_close_wait_goes_straight_to_sigint() {
        let t0 = Instant::now();
        let mut e = Escalation::new(PLAIN_STEPS);
        assert_eq!(e.poll(t0, false), Poll::Do(Action::CloseWindows));
        e.skip_wait();
        assert_eq!(
            e.poll(t0, false),
            Poll::Do(Action::Signal("SIGINT", libc::SIGINT))
        );
    }

    #[test]
    fn protocol_games_get_sigterm_then_sigkill() {
        let steps = protocol_steps(Duration::from_secs(5), Duration::from_secs(2));
        let (done, sig, _) = run(&steps, None, false);
        assert_eq!(done.len(), 3);
        assert_eq!(sig, Some("SIGKILL"));
    }
}
