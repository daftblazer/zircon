//! The frame-time log: with `ZIRCON_UI_FRAMES=<file>` set, one line is appended per presented
//! frame, `<ms since start> <µs since the previous frame of that window> <window>` (`m` the main
//! window, `o` the overlay), for the p99 check. A message makes iced redraw every window, so with
//! both windows up there are two lines per refresh: one per window. Which of the two is drawn first
//! changes from refresh to refresh and the first one waits for the display, so a window's own gaps
//! swing between 0 and two refreshes while it is presented once per refresh all along. The steady
//! measure is the frame clock: a `t` line per `Tick`, with the time since the previous one.

use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use iced::{Event, Subscription, event, window};

struct Log {
    out: std::io::BufWriter<std::fs::File>,
    start: Instant,
    /// The last frame of each window (main, overlay).
    last: [Option<Instant>; 2],
    /// The last tick of the frame clock.
    tick: Option<Instant>,
}

/// Which window a redraw belongs to: the main window and the overlay are told apart by the hash
/// of their ids (`name`), any other window counts as the overlay.
static MAIN: AtomicU64 = AtomicU64::new(0);

/// The window whose redraws are the app's frame clock (see `App::subscription`).
static DRIVER: AtomicU64 = AtomicU64::new(0);

fn hash(id: window::Id) -> u64 {
    crate::motion::key(&id)
}

/// Tells the log which window is the main one.
pub fn name_main(id: window::Id) {
    MAIN.store(hash(id), Ordering::Relaxed);
}

/// Makes `id`'s redraws the frame clock: one `Tick` per refresh, not one per window.
pub fn set_driver(id: window::Id) {
    DRIVER.store(hash(id), Ordering::Relaxed);
}

/// Whether a redraw of `id` is the frame clock's.
pub fn is_driver(id: window::Id) -> bool {
    DRIVER.load(Ordering::Relaxed) == hash(id)
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// Opens the log named by the environment, if any.
pub fn init() {
    let Some(path) = std::env::var_os("ZIRCON_UI_FRAMES") else {
        return;
    };
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(f) => {
            *LOG.lock().expect("frame log lock") = Some(Log {
                out: std::io::BufWriter::new(f),
                start: Instant::now(),
                last: [None, None],
                tick: None,
            });
        }
        Err(e) => eprintln!("frame log {}: {e}", path.to_string_lossy()),
    }
}

/// A frame of window `id` was presented at `at`.
fn frame(at: Instant, id: window::Id) {
    let mut guard = LOG.lock().expect("frame log lock");
    let Some(log) = guard.as_mut() else { return };
    let w = usize::from(hash(id) != MAIN.load(Ordering::Relaxed));
    if let Some(last) = log.last[w] {
        let _ = writeln!(
            log.out,
            "{} {} {}",
            at.saturating_duration_since(log.start).as_millis(),
            at.saturating_duration_since(last).as_micros(),
            ["m", "o"][w]
        );
        let _ = log.out.flush();
    }
    log.last[w] = Some(at);
}

/// The frame clock ticked at `at`: one line, `<ms since start> <µs since the previous tick> t`.
pub fn tick(at: Instant) {
    let mut guard = LOG.lock().expect("frame log lock");
    let Some(log) = guard.as_mut() else { return };
    if let Some(last) = log.tick {
        let _ = writeln!(
            log.out,
            "{} {} t",
            at.saturating_duration_since(log.start).as_millis(),
            at.saturating_duration_since(last).as_micros()
        );
    }
    log.tick = Some(at);
}

/// Listens to redraws without asking for more of them: a screen at rest stays at rest.
pub fn subscription() -> Subscription<crate::app::Message> {
    event::listen_raw(|e, _status, id| {
        if let Event::Window(window::Event::RedrawRequested(at)) = e {
            frame(at, id);
        }
        None
    })
}
