//! The core protocol (docs/core-protocol.md): the console's control socket. Commands arrive on a
//! reader thread and are handed to the UI thread; events are written from anywhere.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use opendisc_protocol::{Command, Event};

static CONTROL: OnceLock<Mutex<UnixStream>> = OnceLock::new();

/// Connects to the console. `on_command` runs on a reader thread for each command, and once with
/// `None` when the console is gone (treated as `quit`).
pub fn connect(
    path: &Path,
    on_command: impl Fn(Option<Command>) + Send + 'static,
) -> Result<(), String> {
    let stream = UnixStream::connect(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    CONTROL
        .set(Mutex::new(stream))
        .map_err(|_| "already connected".to_string())?;
    std::thread::Builder::new()
        .name("control".into())
        .spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                // Unknown commands are ignored.
                if let Some(c) = Command::parse(&line) {
                    on_command(Some(c));
                }
            }
            on_command(None);
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Sends an event to the console; does nothing standalone.
pub fn send(e: Event) {
    if let Some(s) = CONTROL.get() {
        let mut s = s.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(err) = s.write_all(e.to_line().as_bytes()) {
            crate::log(&format!("sending {}: {err}", e.name()));
        }
    }
}

/// Blocks SIGTERM, SIGHUP and SIGINT in every thread and handles them on one: like `quit`
/// (docs/core-protocol.md, Failure rules). Call before any other thread starts.
pub fn handle_signals(on_signal: impl Fn() + Send + 'static) {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let set = SigSet(set);
        std::thread::Builder::new()
            .name("signals".into())
            .spawn(move || {
                let set = set;
                loop {
                    let mut sig = 0;
                    if libc::sigwait(&set.0, &mut sig) == 0 {
                        on_signal();
                    }
                }
            })
            .ok();
    }
}

struct SigSet(libc::sigset_t);
// A plain bit set, only read by the signal thread.
unsafe impl Send for SigSet {}
