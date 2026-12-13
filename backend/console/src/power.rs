//! Sleep and power-off (spec: "SteamOS integration", "Appliance image"). The console holds a
//! logind delay lock; when the system is about to sleep or shut down, from the menu, the power
//! button or anything else, it gets [`Input::PowerDown`] and has until the lock is released to
//! pause or stop the game and write its saves. A suspend or shutdown never catches a game with
//! saves only in staging.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};
use zbus::{Connection, Proxy};

use crate::Input;

/// What the system is about to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerKind {
    /// Suspend: the game is paused and its saves written; it goes on by itself after wake.
    Sleep,
    /// Power off or restart: the game is stopped and its saves written.
    Shutdown,
}

/// The console's answer that it's ready: [`Done::finish`], or dropping every copy.
#[derive(Clone, Default)]
pub struct Done(Arc<Mutex<Option<oneshot::Sender<()>>>>);

impl Done {
    pub fn new() -> (Self, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        (Self(Arc::new(Mutex::new(Some(tx)))), rx)
    }

    pub fn finish(&self) {
        if let Some(tx) = self.0.lock().ok().and_then(|mut t| t.take()) {
            let _ = tx.send(());
        }
    }
}

impl PartialEq for Done {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Done {}

impl std::fmt::Debug for Done {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Done")
    }
}

/// How long the console may hold up a sleep or shutdown. logind waits at most its
/// `InhibitDelayMaxSec` (5 s by default; the appliance image raises it to 20 s), so a game that
/// takes longer than that is cut off by logind anyway.
pub const PREPARE_LIMIT: Duration = Duration::from_secs(18);

const DEST: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

/// Watches logind until `input` closes. Fails if the system bus or logind isn't there (a desktop
/// without logind: no sleep handling, nothing else changes).
pub async fn watch(input: mpsc::Sender<Input>) -> zbus::Result<()> {
    let conn = Connection::system().await?;
    let logind = Proxy::new(&conn, DEST, PATH, MANAGER).await?;
    let mut sleep = logind.receive_signal("PrepareForSleep").await?;
    let mut shutdown = logind.receive_signal("PrepareForShutdown").await?;
    let mut lock = Some(inhibit(&logind).await?);
    loop {
        let (kind, starting) = tokio::select! {
            m = sleep.next() => (PowerKind::Sleep, m),
            m = shutdown.next() => (PowerKind::Shutdown, m),
            _ = input.closed() => return Ok(()),
        };
        let Some(msg) = starting else {
            return Ok(());
        };
        let starting: bool = msg.body().deserialize().unwrap_or(false);
        if starting {
            prepare(&input, kind).await;
            // Released: logind goes ahead.
            lock = None;
        } else {
            if lock.is_none() {
                // Woken up (or a shutdown was cancelled): hold the lock again for next time.
                lock = inhibit(&logind).await.ok();
            }
            if kind == PowerKind::Sleep {
                let _ = input.send(Input::Woke).await;
            }
        }
    }
}

/// A delay lock on sleep and shutdown; held as long as the returned fd is open.
async fn inhibit(logind: &Proxy<'_>) -> zbus::Result<zbus::zvariant::OwnedFd> {
    logind
        .call(
            "Inhibit",
            &(
                "sleep:shutdown",
                "Zircon",
                "Saving games before the console sleeps or turns off",
                "delay",
            ),
        )
        .await
}

/// Tells the console and waits until it's ready, or [`PREPARE_LIMIT`].
pub async fn prepare(input: &mpsc::Sender<Input>, kind: PowerKind) {
    let (done, rx) = Done::new();
    if input.send(Input::PowerDown { kind, done }).await.is_err() {
        return;
    }
    let _ = tokio::time::timeout(PREPARE_LIMIT, rx).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn prepare_waits_for_the_console() {
        let (tx, mut rx) = mpsc::channel(4);
        let console = tokio::spawn(async move {
            let Some(Input::PowerDown { kind, done }) = rx.recv().await else {
                panic!("no PowerDown");
            };
            assert_eq!(kind, PowerKind::Sleep);
            tokio::time::sleep(Duration::from_millis(50)).await;
            done.finish();
        });
        let t = std::time::Instant::now();
        prepare(&tx, PowerKind::Sleep).await;
        assert!(t.elapsed() >= Duration::from_millis(50));
        console.await.unwrap();
    }

    #[tokio::test]
    async fn a_console_that_drops_the_answer_doesnt_hold_things_up() {
        let (tx, mut rx) = mpsc::channel(4);
        tokio::spawn(async move { drop(rx.recv().await) });
        tokio::time::timeout(Duration::from_secs(2), prepare(&tx, PowerKind::Shutdown))
            .await
            .expect("prepare returned when the answer was dropped");
    }
}
