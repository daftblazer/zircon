//! Gamepad input for the shell, through SDL3 on its own thread.
//!
//! Pads are read even while a core's window has focus (SDL's background-events hint): the shell
//! owns the Back + Start combo that opens the in-game menu. Buttons become navigation actions:
//! `up` `down` `left` `right` (with repeat, D-pad or left stick), `accept` (A), `back` (B), `x`,
//! `y`, `start`, `select`, and `combo` (Back + Start held for 1 s).
//!
//! For scripted tests the thread can attach a virtual SDL gamepad and press its buttons, so
//! tests go through the same path as a real pad.

use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use sdl3_sys::everything::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    A,
    B,
    X,
    Y,
    Start,
    Back,
    Up,
    Down,
    Left,
    Right,
}

impl Button {
    pub fn parse(s: &str) -> Option<Button> {
        Some(match s {
            "a" => Button::A,
            "b" => Button::B,
            "x" => Button::X,
            "y" => Button::Y,
            "start" => Button::Start,
            "back" | "select" => Button::Back,
            "up" => Button::Up,
            "down" => Button::Down,
            "left" => Button::Left,
            "right" => Button::Right,
            _ => return None,
        })
    }

    fn sdl(self) -> SDL_GamepadButton {
        match self {
            Button::A => SDL_GAMEPAD_BUTTON_SOUTH,
            Button::B => SDL_GAMEPAD_BUTTON_EAST,
            Button::X => SDL_GAMEPAD_BUTTON_WEST,
            Button::Y => SDL_GAMEPAD_BUTTON_NORTH,
            Button::Start => SDL_GAMEPAD_BUTTON_START,
            Button::Back => SDL_GAMEPAD_BUTTON_BACK,
            Button::Up => SDL_GAMEPAD_BUTTON_DPAD_UP,
            Button::Down => SDL_GAMEPAD_BUTTON_DPAD_DOWN,
            Button::Left => SDL_GAMEPAD_BUTTON_DPAD_LEFT,
            Button::Right => SDL_GAMEPAD_BUTTON_DPAD_RIGHT,
        }
    }
}

/// Commands for the virtual test pad.
pub enum PadCmd {
    Set(Button, bool),
}

/// Whether pads with Nintendo's letters are read by their letters (A at the right): the setting, or
/// the running game's own.
static BY_LETTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn by_letter(on: bool) {
    BY_LETTER.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The button as the layout has it; SDL names buttons by place.
fn laid_out(b: SDL_GamepadButton, nintendo_pad: bool, by_letter: bool) -> SDL_GamepadButton {
    if !(nintendo_pad && by_letter) {
        return b;
    }
    match b {
        SDL_GAMEPAD_BUTTON_SOUTH => SDL_GAMEPAD_BUTTON_EAST,
        SDL_GAMEPAD_BUTTON_EAST => SDL_GAMEPAD_BUTTON_SOUTH,
        SDL_GAMEPAD_BUTTON_WEST => SDL_GAMEPAD_BUTTON_NORTH,
        SDL_GAMEPAD_BUTTON_NORTH => SDL_GAMEPAD_BUTTON_WEST,
        b => b,
    }
}

/// Whether the pad an event came from has Nintendo's letters (as the input service tells it).
fn nintendo_pad(id: SDL_JoystickID) -> bool {
    // SAFETY: both take any id; an unknown one has no type and vendor 0.
    let (kind, vendor) = unsafe { (SDL_GetGamepadTypeForID(id), SDL_GetGamepadVendorForID(id)) };
    matches!(
        kind,
        SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO
            | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT
            | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT
            | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR
    ) || zircon_input::proto::PadKind::from_vendor(vendor) == zircon_input::proto::PadKind::Nintendo
}

const COMBO_HOLD: Duration = Duration::from_secs(1);
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(110);
const STICK_ON: i16 = 16000;
const STICK_OFF: i16 = 8000;

fn action(button: SDL_GamepadButton) -> Option<&'static str> {
    Some(match button {
        SDL_GAMEPAD_BUTTON_SOUTH => "accept",
        SDL_GAMEPAD_BUTTON_EAST => "back",
        SDL_GAMEPAD_BUTTON_WEST => "x",
        SDL_GAMEPAD_BUTTON_NORTH => "y",
        SDL_GAMEPAD_BUTTON_START => "start",
        SDL_GAMEPAD_BUTTON_BACK => "select",
        SDL_GAMEPAD_BUTTON_DPAD_UP => "up",
        SDL_GAMEPAD_BUTTON_DPAD_DOWN => "down",
        SDL_GAMEPAD_BUTTON_DPAD_LEFT => "left",
        SDL_GAMEPAD_BUTTON_DPAD_RIGHT => "right",
        _ => return None,
    })
}

fn is_direction(a: &str) -> bool {
    matches!(a, "up" | "down" | "left" | "right")
}

/// Starts the pad thread. `emit` is called (on that thread) for every action.
pub fn spawn(
    emit: impl Fn(&'static str) + Send + 'static,
    cmds: Receiver<PadCmd>,
    virtual_pad: bool,
) {
    std::thread::Builder::new()
        .name("gamepad".into())
        .spawn(move || run(emit, cmds, virtual_pad))
        .expect("starting the gamepad thread");
}

fn run(emit: impl Fn(&'static str), cmds: Receiver<PadCmd>, virtual_pad: bool) {
    unsafe {
        SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
        // The console's virtual pads (zircon-input) mirror the real ones for games: reading
        // them as well would count every press twice.
        let ignore =
            std::ffi::CString::new(zircon_input::ignore_virtual_pads()).expect("an id has no NUL");
        SDL_SetHint(SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES, ignore.as_ptr());
        if !SDL_Init(SDL_INIT_GAMEPAD) {
            eprintln!("gamepad: SDL_Init failed; no controller input");
            return;
        }
    }
    let vjoy = if virtual_pad {
        unsafe {
            let mut d = SDL_VirtualJoystickDesc::new();
            d.r#type = SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16;
            d.nbuttons = SDL_GAMEPAD_BUTTON_COUNT.0 as u16;
            d.naxes = SDL_GAMEPAD_AXIS_COUNT.0 as u16;
            d.name = c"Zircon test pad".as_ptr();
            let id = SDL_AttachVirtualJoystick(&d);
            SDL_OpenJoystick(id)
        }
    } else {
        std::ptr::null_mut()
    };

    let mut held: HashMap<i32, Instant> = HashMap::new();
    // What each held button was read as when it went down: the layout may change before it comes up.
    let mut read_as: HashMap<i32, SDL_GamepadButton> = HashMap::new();
    let mut combo_sent = false;
    let mut repeat: Option<(&'static str, Instant)> = None;
    let mut stick: [Option<&'static str>; 2] = [None, None];

    loop {
        while let Ok(cmd) = cmds.try_recv() {
            let PadCmd::Set(b, down) = cmd;
            if !vjoy.is_null() {
                unsafe { SDL_SetJoystickVirtualButton(vjoy, b.sdl().0, down) };
            }
        }
        let mut ev = SDL_Event::default();
        while unsafe { SDL_PollEvent(&mut ev) } {
            let kind = unsafe { ev.r#type };
            if kind == SDL_EVENT_GAMEPAD_ADDED.0 {
                unsafe { SDL_OpenGamepad(ev.gdevice.which) };
            } else if kind == SDL_EVENT_GAMEPAD_BUTTON_DOWN.0 {
                let raw = SDL_GamepadButton(unsafe { ev.gbutton.button } as i32);
                let b = laid_out(
                    raw,
                    nintendo_pad(unsafe { ev.gbutton.which }),
                    BY_LETTER.load(std::sync::atomic::Ordering::Relaxed),
                );
                read_as.insert(raw.0, b);
                held.insert(b.0, Instant::now());
                if let Some(a) = action(b) {
                    if is_direction(a) {
                        repeat = Some((a, Instant::now() + REPEAT_DELAY));
                    }
                    emit(a);
                }
            } else if kind == SDL_EVENT_GAMEPAD_BUTTON_UP.0 {
                let raw = SDL_GamepadButton(unsafe { ev.gbutton.button } as i32);
                let b = read_as.remove(&raw.0).unwrap_or(raw);
                held.remove(&b.0);
                if repeat.is_some_and(|(a, _)| Some(a) == action(b)) {
                    repeat = None;
                }
                // A's release: only the installer's "hold A" reads it (the app's route()).
                if b == SDL_GAMEPAD_BUTTON_SOUTH {
                    emit("accept-up");
                }
                if b == SDL_GAMEPAD_BUTTON_START || b == SDL_GAMEPAD_BUTTON_BACK {
                    combo_sent = false;
                }
            } else if kind == SDL_EVENT_GAMEPAD_AXIS_MOTION.0 {
                let (axis, value) = unsafe { (ev.gaxis.axis as i32, ev.gaxis.value) };
                let (slot, neg, pos) = match SDL_GamepadAxis(axis) {
                    SDL_GAMEPAD_AXIS_LEFTX => (0, "left", "right"),
                    SDL_GAMEPAD_AXIS_LEFTY => (1, "up", "down"),
                    _ => continue,
                };
                let now = if value <= -STICK_ON {
                    Some(neg)
                } else if value >= STICK_ON {
                    Some(pos)
                } else if value.unsigned_abs() < STICK_OFF as u16 {
                    None
                } else {
                    stick[slot]
                };
                if now != stick[slot] {
                    if let Some(a) = now {
                        emit(a);
                        repeat = Some((a, Instant::now() + REPEAT_DELAY));
                    } else if repeat.is_some_and(|(a, _)| Some(a) == stick[slot]) {
                        repeat = None;
                    }
                    stick[slot] = now;
                }
            }
        }
        let since = |b: SDL_GamepadButton| held.get(&b.0).map(|t| t.elapsed());
        if let (Some(a), Some(b)) = (
            since(SDL_GAMEPAD_BUTTON_BACK),
            since(SDL_GAMEPAD_BUTTON_START),
        ) && !combo_sent
            && a.min(b) >= COMBO_HOLD
        {
            combo_sent = true;
            emit("combo");
        }
        if let Some((a, at)) = repeat
            && Instant::now() >= at
        {
            emit(a);
            repeat = Some((a, Instant::now() + REPEAT_EVERY));
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_nintendo_pad_is_read_by_its_letters() {
        let (south, east) = (SDL_GAMEPAD_BUTTON_SOUTH, SDL_GAMEPAD_BUTTON_EAST);
        let (west, north) = (SDL_GAMEPAD_BUTTON_WEST, SDL_GAMEPAD_BUTTON_NORTH);
        assert_eq!(action(laid_out(east, true, true)), Some("accept"));
        assert_eq!(action(laid_out(south, true, true)), Some("back"));
        assert_eq!(action(laid_out(north, true, true)), Some("x"));
        assert_eq!(action(laid_out(west, true, true)), Some("y"));
        for (pad, on) in [(true, false), (false, true)] {
            assert!(laid_out(south, pad, on) == south);
            assert!(laid_out(north, pad, on) == north);
        }
    }
}
