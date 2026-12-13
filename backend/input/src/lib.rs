//! The virtual pad's identity, and the settings that keep games on it.
//!
//! The console owns every physical pad (the `zircon-input` service) and gives each player one
//! virtual Xbox 360 pad. Games must see only those. Both ways a game reads pads look at the
//! vendor and product id, so one id tells virtual from real:
//!
//! - native Linux games (SDL): `SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT` names the virtual id,
//!   which makes SDL ignore every other pad, whatever its id;
//! - Windows games (Wine's winebus, whose SDL backend reads the same variable; its hidraw
//!   backend is not switched off yet).
//!
//! The id is Steam's own virtual pad (28de:11ff), which SDL and Wine already treat as an Xbox 360
//! pad. A real Xbox pad is 045e:028e, so "everything except 045e:028e" would let real pads through.

pub mod client;
pub mod layout;
pub mod proto;

/// Valve's vendor id.
pub const VIRTUAL_VENDOR: u16 = 0x28de;
/// "Steam Virtual Gamepad".
pub const VIRTUAL_PRODUCT: u16 = 0x11ff;
/// The device name of a virtual pad.
pub const VIRTUAL_NAME: &str = "Zircon Virtual Gamepad";

/// `vendor/product` as SDL's device lists write it.
fn virtual_id() -> String {
    format!("0x{VIRTUAL_VENDOR:04x}/0x{VIRTUAL_PRODUCT:04x}")
}

/// The SDL hint (and environment variable) value that makes SDL skip the virtual pads: for the
/// shell, which reads the real pads, and for the service itself.
pub fn ignore_virtual_pads() -> String {
    virtual_id()
}

/// What a game's environment gets so that it sees the virtual pads and no real one. A
/// passthrough game (see [`layout::GameLayout::passthrough`]) gets nothing: the service takes its
/// virtual pads away while it runs, and the game reads the real pads itself.
pub fn game_env(passthrough: bool) -> Vec<(&'static str, String)> {
    if passthrough {
        return Vec::new();
    }
    vec![
        // SDL (also read by Wine's winebus for its SDL, udev and hidraw paths): only the virtual pad.
        ("SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT", virtual_id()),
        // SDL hides Steam's virtual pad id unless told otherwise (Steam sets this for its games).
        ("SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD", "1".into()),
        // SDL's own raw-HID drivers would open the real pads' hidraw nodes.
        ("SDL_JOYSTICK_HIDAPI", "0".into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_games_get_no_hiding_environment() {
        assert!(game_env(true).is_empty());
    }

    #[test]
    fn ids_are_written_as_sdl_reads_them() {
        assert_eq!(ignore_virtual_pads(), "0x28de/0x11ff");
        assert!(
            game_env(false)
                .iter()
                .any(|(k, v)| *k == "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT"
                    && v == "0x28de/0x11ff")
        );
    }
}
