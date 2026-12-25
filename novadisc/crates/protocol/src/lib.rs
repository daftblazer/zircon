//! Types shared by a player and the game SDK: console protocol messages and the game config
//! file. The authoritative description is `docs/console-protocol.md`.

pub mod config;
pub mod device;
pub mod message;
pub mod path;

pub use config::GameConfig;
pub use device::{Device, DeviceUpdate, Mode, Power};
pub use message::{CardInfo, CardPurpose, Command, Event};

/// Console protocol version this crate speaks.
pub const PROTOCOL: u32 = 0;

/// Longest accepted control message line, in bytes (newline excluded).
pub const MAX_LINE: usize = 64 * 1024;
