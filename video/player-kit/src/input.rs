//! The buttons every video core understands, from the keyboard and from gamepads (gilrs).
//!
//! Gamepad (Steam Input presents an Xbox-style pad in Game Mode): D-pad / left stick move,
//! A OK, B back, Start pop-up menu, Back (Select) top menu, Y skip to main, X play/pause,
//! LB/RB previous/next chapter.
//!
//! Start and Back act on release, and not when the other one was pressed meanwhile: holding
//! both is the console's menu (docs/core-protocol.md, Video cores and disc menus).

use std::time::{Duration, Instant};

use gilrs::{Axis, EventType, Gilrs};
use slint::platform::Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    /// The disc's pop-up menu (Start).
    Popup,
    /// The disc's top menu (Back / Select).
    TopMenu,
    /// Skip to the main title (Y).
    Main,
    PlayPause,
    ChapterPrev,
    ChapterNext,
    /// Desktop testing only (F11).
    Fullscreen,
    /// Desktop testing only (F10, Ctrl+Q): the same as the console's `quit`.
    Quit,
}

impl Button {
    pub fn is_direction(self) -> bool {
        matches!(
            self,
            Button::Up | Button::Down | Button::Left | Button::Right
        )
    }

    /// Names used by test scripts (`script.rs`).
    pub fn parse(name: &str) -> Option<Button> {
        Some(match name {
            "up" => Button::Up,
            "down" => Button::Down,
            "left" => Button::Left,
            "right" => Button::Right,
            "ok" => Button::Ok,
            "back" => Button::Back,
            "popup" => Button::Popup,
            "top" => Button::TopMenu,
            "main" => Button::Main,
            "pause" => Button::PlayPause,
            "chapter-prev" => Button::ChapterPrev,
            "chapter-next" => Button::ChapterNext,
            "quit" => Button::Quit,
            _ => return None,
        })
    }
}

/// Desktop keyboard: arrows, Enter/Space, Esc/Backspace, Tab/F1/p pop-up, Home/t top menu,
/// m main, k pause, PgUp/PgDn or [ ] chapter, F11/f fullscreen, F10/Ctrl+Q quit.
pub fn from_key(text: &str, ctrl: bool) -> Option<Button> {
    let is = |k: Key| text == slint::SharedString::from(k).as_str();
    let b = if is(Key::UpArrow) {
        Button::Up
    } else if is(Key::DownArrow) {
        Button::Down
    } else if is(Key::LeftArrow) {
        Button::Left
    } else if is(Key::RightArrow) {
        Button::Right
    } else if is(Key::Return) || text == " " {
        Button::Ok
    } else if is(Key::Escape) || is(Key::Backspace) {
        Button::Back
    } else if is(Key::Tab) || is(Key::F1) {
        Button::Popup
    } else if is(Key::Home) {
        Button::TopMenu
    } else if is(Key::PageUp) {
        Button::ChapterPrev
    } else if is(Key::PageDown) {
        Button::ChapterNext
    } else if is(Key::F11) {
        Button::Fullscreen
    } else if is(Key::F10) || (ctrl && text.eq_ignore_ascii_case("q")) {
        Button::Quit
    } else {
        match text {
            "p" => Button::Popup,
            "t" => Button::TopMenu,
            "m" => Button::Main,
            "k" => Button::PlayPause,
            "f" => Button::Fullscreen,
            "[" => Button::ChapterPrev,
            "]" => Button::ChapterNext,
            _ => return None,
        }
    };
    Some(b)
}

const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_RATE: Duration = Duration::from_millis(120);
const STICK_ON: f32 = 0.6;
const STICK_OFF: f32 = 0.35;

/// Polls gilrs; call [`poll`](Gamepads::poll) every frame or so.
pub struct Gamepads {
    gilrs: Option<Gilrs>,
    /// Held direction (from d-pad or stick) and when it repeats next.
    held: Option<(Button, Instant)>,
    stick: Option<Button>,
    /// Start and Select held, and whether both were down together this time (the console's
    /// menu combo, not ours).
    start: bool,
    select: bool,
    chord: bool,
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepads {
    pub fn new() -> Self {
        let gilrs = Gilrs::new()
            .map_err(|e| crate::log(&format!("gamepad support unavailable: {e}")))
            .ok();
        Gamepads {
            gilrs,
            held: None,
            stick: None,
            start: false,
            select: false,
            chord: false,
        }
    }

    pub fn poll(&mut self) -> Vec<Button> {
        use gilrs::Button as G;
        let mut out = Vec::new();
        let Some(gilrs) = &mut self.gilrs else {
            return out;
        };
        while let Some(ev) = gilrs.next_event() {
            match ev.event {
                EventType::ButtonPressed(b @ (G::Start | G::Select), _) => {
                    if b == G::Start {
                        self.start = true;
                    } else {
                        self.select = true;
                    }
                    if self.start && self.select {
                        self.chord = true;
                    }
                }
                EventType::ButtonReleased(b @ (G::Start | G::Select), _) => {
                    if b == G::Start {
                        self.start = false;
                    } else {
                        self.select = false;
                    }
                    if !self.chord
                        && let Some(a) = button(b)
                    {
                        out.push(a);
                    }
                    if !self.start && !self.select {
                        self.chord = false;
                    }
                }
                EventType::ButtonPressed(b, _) => {
                    if let Some(dir) = dpad(b) {
                        self.held = Some((dir, Instant::now() + REPEAT_DELAY));
                        out.push(dir);
                    } else if let Some(a) = button(b) {
                        out.push(a);
                    }
                }
                EventType::ButtonReleased(b, _) => {
                    if dpad(b).is_some_and(|d| self.held.is_some_and(|(h, _)| h == d)) {
                        self.held = None;
                    }
                }
                EventType::AxisChanged(Axis::LeftStickX | Axis::LeftStickY, _, _) => {
                    let pad = gilrs.gamepad(ev.id);
                    let (x, y) = (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY));
                    let dir = stick_direction(x, y, self.stick);
                    if dir != self.stick {
                        self.stick = dir;
                        match dir {
                            Some(d) => {
                                self.held = Some((d, Instant::now() + REPEAT_DELAY));
                                out.push(d);
                            }
                            None => self.held = None,
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some((dir, next)) = &mut self.held {
            let now = Instant::now();
            if now >= *next {
                *next = now + REPEAT_RATE;
                out.push(*dir);
            }
        }
        out
    }
}

fn dpad(b: gilrs::Button) -> Option<Button> {
    use gilrs::Button as G;
    Some(match b {
        G::DPadUp => Button::Up,
        G::DPadDown => Button::Down,
        G::DPadLeft => Button::Left,
        G::DPadRight => Button::Right,
        _ => return None,
    })
}

fn button(b: gilrs::Button) -> Option<Button> {
    use gilrs::Button as G;
    Some(match b {
        G::South => Button::Ok,
        G::East => Button::Back,
        G::Start => Button::Popup,
        G::Select => Button::TopMenu,
        G::North => Button::Main,
        G::West => Button::PlayPause,
        // gilrs calls the shoulder buttons (LB/RB) triggers.
        G::LeftTrigger => Button::ChapterPrev,
        G::RightTrigger => Button::ChapterNext,
        _ => return None,
    })
}

/// Stick to direction with hysteresis; gilrs Y is positive up.
fn stick_direction(x: f32, y: f32, current: Option<Button>) -> Option<Button> {
    let threshold = if current.is_some() {
        STICK_OFF
    } else {
        STICK_ON
    };
    if x.abs().max(y.abs()) < threshold {
        return None;
    }
    Some(if x.abs() > y.abs() {
        if x > 0.0 { Button::Right } else { Button::Left }
    } else if y > 0.0 {
        Button::Up
    } else {
        Button::Down
    })
}
