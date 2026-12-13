//! Running a game (`docs/disc-format.md`, `console-protocol.md`): choosing which
//! launch entry of a disc this console can run, preparing its Wine prefix (Windows games) and
//! running the process, with the console protocol over a control socket or, for a plain game,
//! signals.

pub mod dirs;
pub mod ids;
pub mod marks;
pub mod plan;
pub mod quit;
mod session;
pub mod version;
mod window;
mod wine;

pub use plan::{NothingRuns, Plan, Program, choose};
pub use session::{GameSession, LaunchError, LaunchOptions, QuitOutcome, SessionMsg, timeouts};
