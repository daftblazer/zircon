//! `zircon-input`: the service that owns every physical gamepad.
//!
//! It reads the real pads through SDL3 (its gamepad database and the PlayStation and Switch
//! drivers give every pad one layout), mirrors each player's pad onto a virtual Xbox 360 pad on
//! /dev/uinput, and sends the game's rumble back to the real pad. Games are pointed at the
//! virtual pads only (see the library); the shell reads the real ones. A pad that is unplugged
//! keeps its slot and its virtual pad, so a game never loses a pad when a cable moves.
//!
//! Between the real pad and the virtual one sit the layouts (`layout`): the Nintendo swap,
//! per-game remaps and deadzones. Holding Guide for a second turns a pad into a mouse
//! (`mouse`). The shell talks to the service over a unix socket (`control`, protocol in the
//! library's `proto`); nothing needs it to be there.
//!
//! One thread: it waits for SDL events in 1 ms steps and, between them, answers the socket, the
//! mouse and the virtual pads' force-feedback requests.

mod control;
mod mouse;
mod slots;
mod uinput;

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sdl3_sys::everything::*;
use serde_json::{Value, json};

use control::{Incoming, Server};
use mouse::Pointer;
use slots::Slots;
use uinput::{Rumble, VirtualMouse, VirtualPad};
use zircon_input::layout::{Control, Effective, Layouts, PadState, translate};
use zircon_input::proto::{Event, PadInfo, PadKind, Request, socket_path};

/// How long a loop turn waits for a pad event before checking the socket, the mouse and the
/// virtual pads for rumble. This bounds the added input latency and the rumble reaction time.
const WAIT_MS: i32 = 1;
/// Rumble with no length in the effect plays until stopped; SDL wants an end, so ten minutes.
const OPEN_ENDED_RUMBLE_MS: u32 = 10 * 60 * 1000;
/// A watched pad's live state goes out at most this often.
const WATCH_EVERY: Duration = Duration::from_millis(16);
/// Batteries are read this often.
const BATTERY_EVERY: Duration = Duration::from_secs(10);

/// A plugged-in physical pad.
struct Real {
    pad: *mut SDL_Gamepad,
    slot: usize,
    name: String,
    kind: PadKind,
    battery: Option<u8>,
    charging: bool,
    /// What the pad reports now.
    state: PadState,
    /// This pad drives the virtual mouse.
    mouse: bool,
    /// Guide went down at this moment and hasn't been counted as a long hold yet.
    guide_since: Option<Instant>,
    /// Guide is held from before a mode change: it is not the game's or the mouse's until released.
    guide_masked: bool,
    /// The dock button (combination) went down at this moment; a release before the mouse-mode
    /// hold time is a tap and opens the dock.
    dock_since: Option<Instant>,
    /// The dock combination was used up (the hold turned mouse mode on or off): no tap on release.
    dock_dead: bool,
    /// The buttons that were down when the dock closed (the B that closed it): the dock's, not
    /// the game's, until each is let go.
    held_over: u32,
}

struct Service {
    slots: Slots<String>,
    /// Real pads by SDL instance id.
    real: HashMap<SDL_JoystickID, Real>,
    /// One virtual pad per slot ever used; it outlives the real pad. `None` while a passthrough
    /// game runs (the game reads the real pads).
    virt: Vec<Option<VirtualPad>>,
    /// What each virtual pad shows now.
    last_out: Vec<PadState>,
    layouts: Layouts,
    layouts_path: PathBuf,
    /// The layout in force now (the running game's, or the defaults).
    eff: Effective,
    /// Games announced over the socket, by connection; the newest is the running one.
    games: Vec<(u64, String)>,
    /// The running game reads the real pads (fixed when it started).
    passthrough: bool,
    /// Held for a second, these turn a pad into a mouse and back: Guide, unless
    /// `ZIRCON_INPUT_MODE_BUTTON` says otherwise (`back+lb`; tests use it, so no fake pad ever
    /// presses a real console's Guide).
    combo: Vec<Control>,
    /// A short press of these opens the quick dock: Guide, unless `ZIRCON_INPUT_DOCK_BUTTON`
    /// says otherwise (`back+rb`; tests use it, for the same reason as `combo`).
    dock_combo: Vec<Control>,
    /// The shell's quick dock is open: the game sees idle pads.
    dock_open: bool,
    server: Option<Server>,
    mouse_dev: Option<VirtualMouse>,
    pointer: Pointer,
    /// The pointer as last written to the device.
    pointer_out: (i32, i32),
    clicks: (bool, bool),
    last_step: Instant,
    /// The output's size (for the pointer's aspect).
    screen: (u32, u32),
    watch_dirty: bool,
    last_watch: Instant,
    last_battery: Instant,
}

fn main() {
    // For tests: the value the shell gives SDL's ignore hint, so a probe can read pads the shell's way.
    if std::env::args().nth(1).as_deref() == Some("--print-ignore") {
        println!("{}", zircon_input::ignore_virtual_pads());
        return;
    }
    // SAFETY: hints are set before SDL starts, from one thread.
    unsafe {
        // No window: pads are read in the background.
        SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
        // SIGTERM ends the process (the virtual pads go with its uinput files), not an SDL quit event.
        SDL_SetHint(SDL_HINT_NO_SIGNAL_HANDLERS, c"1".as_ptr());
        // Never read our own virtual pads back.
        let ignore = CString::new(zircon_input::ignore_virtual_pads()).expect("no NUL");
        SDL_SetHint(SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES, ignore.as_ptr());
        if !SDL_Init(SDL_INIT_GAMEPAD) {
            eprintln!("zircon-input: SDL_Init failed: {}", sdl_error());
            std::process::exit(1);
        }
    }
    let state_dir = std::env::var_os("ZIRCON_INPUT_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/lib/zircon-input"));
    let layouts_path = state_dir.join("layouts.json");
    let layouts = Layouts::load(&layouts_path);
    let server = match Server::bind(&socket_path()) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!(
                "zircon-input: no control socket at {} ({e}); pads work, the shell can't reach the service",
                socket_path().display()
            );
            None
        }
    };
    let mut svc = Service {
        slots: Slots::new(),
        real: HashMap::new(),
        virt: Vec::new(),
        last_out: Vec::new(),
        eff: layouts.effective(None),
        layouts,
        layouts_path,
        games: Vec::new(),
        passthrough: false,
        combo: mode_combo(),
        dock_combo: dock_combo(),
        dock_open: false,
        server,
        mouse_dev: std::env::var_os("ZIRCON_EAGER_MOUSE").and_then(|_| VirtualMouse::create().ok()),
        pointer: Pointer::default(),
        pointer_out: (0, 0),
        clicks: (false, false),
        last_step: Instant::now(),
        screen: (1920, 1080),
        watch_dirty: false,
        last_watch: Instant::now(),
        last_battery: Instant::now(),
    };
    eprintln!("zircon-input: ready");
    loop {
        let mut ev = SDL_Event::default();
        // SAFETY: plain SDL calls on this thread.
        if unsafe { SDL_WaitEventTimeout(&mut ev, WAIT_MS) } {
            svc.handle(&ev);
            // Drain the rest without waiting.
            while unsafe { SDL_PollEvent(&mut ev) } {
                svc.handle(&ev);
            }
        }
        svc.tick();
    }
}

/// The mouse-mode button combination (see `Service::combo`).
fn mode_combo() -> Vec<Control> {
    button_combo("ZIRCON_INPUT_MODE_BUTTON")
}

/// The dock button combination (see `Service::dock_combo`).
fn dock_combo() -> Vec<Control> {
    button_combo("ZIRCON_INPUT_DOCK_BUTTON")
}

/// A button combination from an environment variable (`back+lb`), Guide when it is unset.
fn button_combo(var: &str) -> Vec<Control> {
    let parsed: Option<Vec<Control>> = std::env::var(var).ok().and_then(|v| {
        v.split('+')
            .map(|n| serde_json::from_value(Value::String(n.trim().to_lowercase())).ok())
            .collect()
    });
    parsed
        .filter(|c| !c.is_empty())
        .unwrap_or(vec![Control::Guide])
}

fn sdl_error() -> String {
    // SAFETY: SDL_GetError returns a valid C string.
    unsafe { CStr::from_ptr(SDL_GetError()) }
        .to_string_lossy()
        .into_owned()
}

/// The control a button event is, with the D-pad as its four directions.
fn control_of(b: SDL_GamepadButton) -> Option<Control> {
    Some(match b {
        SDL_GAMEPAD_BUTTON_SOUTH => Control::A,
        SDL_GAMEPAD_BUTTON_EAST => Control::B,
        SDL_GAMEPAD_BUTTON_WEST => Control::X,
        SDL_GAMEPAD_BUTTON_NORTH => Control::Y,
        SDL_GAMEPAD_BUTTON_LEFT_SHOULDER => Control::Lb,
        SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER => Control::Rb,
        SDL_GAMEPAD_BUTTON_BACK => Control::Back,
        SDL_GAMEPAD_BUTTON_START => Control::Start,
        SDL_GAMEPAD_BUTTON_GUIDE => Control::Guide,
        SDL_GAMEPAD_BUTTON_LEFT_STICK => Control::L3,
        SDL_GAMEPAD_BUTTON_RIGHT_STICK => Control::R3,
        SDL_GAMEPAD_BUTTON_DPAD_UP => Control::Up,
        SDL_GAMEPAD_BUTTON_DPAD_DOWN => Control::Down,
        SDL_GAMEPAD_BUTTON_DPAD_LEFT => Control::Left,
        SDL_GAMEPAD_BUTTON_DPAD_RIGHT => Control::Right,
        _ => return None,
    })
}

fn button_code(c: Control) -> Option<u16> {
    Some(match c {
        Control::A => uinput::BTN_A,
        Control::B => uinput::BTN_B,
        Control::X => uinput::BTN_X,
        Control::Y => uinput::BTN_Y,
        Control::Lb => uinput::BTN_TL,
        Control::Rb => uinput::BTN_TR,
        Control::Back => uinput::BTN_SELECT,
        Control::Start => uinput::BTN_START,
        Control::Guide => uinput::BTN_MODE,
        Control::L3 => uinput::BTN_THUMBL,
        Control::R3 => uinput::BTN_THUMBR,
        _ => return None,
    })
}

/// SDL's idea of what kind of pad this is, else the vendor's.
fn kind_of(pad: *mut SDL_Gamepad) -> PadKind {
    // SAFETY: `pad` is an open pad.
    let (t, vendor) = unsafe { (SDL_GetGamepadType(pad), SDL_GetGamepadVendor(pad)) };
    match t {
        SDL_GAMEPAD_TYPE_XBOX360 | SDL_GAMEPAD_TYPE_XBOXONE => PadKind::Xbox,
        SDL_GAMEPAD_TYPE_PS3 | SDL_GAMEPAD_TYPE_PS4 | SDL_GAMEPAD_TYPE_PS5 => PadKind::PlayStation,
        SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO
        | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT
        | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT
        | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR => PadKind::Nintendo,
        _ => PadKind::from_vendor(vendor),
    }
}

/// Charge in percent and whether it is charging, for pads with a battery.
fn battery_of(pad: *mut SDL_Gamepad) -> (Option<u8>, bool) {
    let mut percent = -1;
    // SAFETY: `pad` is an open pad; `percent` is a live int.
    let state = unsafe { SDL_GetGamepadPowerInfo(pad, &mut percent) };
    let has = matches!(
        state,
        SDL_POWERSTATE_ON_BATTERY | SDL_POWERSTATE_CHARGING | SDL_POWERSTATE_CHARGED
    );
    (
        (has && percent >= 0).then(|| percent.clamp(0, 100) as u8),
        state == SDL_POWERSTATE_CHARGING,
    )
}

impl Service {
    fn handle(&mut self, ev: &SDL_Event) {
        // SAFETY: the union member read matches the event type checked first.
        unsafe {
            let kind = SDL_EventType(ev.r#type as _);
            match kind {
                SDL_EVENT_GAMEPAD_ADDED => self.add(ev.gdevice.which),
                SDL_EVENT_GAMEPAD_REMOVED => self.remove(ev.gdevice.which),
                SDL_EVENT_GAMEPAD_BUTTON_DOWN | SDL_EVENT_GAMEPAD_BUTTON_UP => {
                    let b = ev.gbutton;
                    self.button(b.which, SDL_GamepadButton(b.button as i32), b.down);
                }
                SDL_EVENT_GAMEPAD_AXIS_MOTION => {
                    let a = ev.gaxis;
                    self.axis(a.which, SDL_GamepadAxis(a.axis as i32), a.value);
                }
                SDL_EVENT_JOYSTICK_BATTERY_UPDATED => self.read_batteries(),
                _ => {}
            }
        }
    }

    /// Work between SDL events: the socket, mouse mode, rumble, the watched pad.
    fn tick(&mut self) {
        self.serve();
        let now = Instant::now();
        // Guide held long enough: mouse mode on or off.
        let held: Vec<usize> = self
            .real
            .values()
            .filter(|r| {
                r.guide_since
                    .is_some_and(|t| now - t >= Duration::from_millis(mouse::HOLD_MS))
            })
            .map(|r| r.slot)
            .collect();
        for slot in held {
            if let Some(r) = self.real.values_mut().find(|r| r.slot == slot) {
                r.guide_since = None;
                r.dock_since = None;
                r.dock_dead = true;
                let on = !r.mouse;
                self.set_mouse(slot, on);
            }
        }
        self.step_mouse(now);
        self.rumble();
        if self.watch_dirty && now - self.last_watch >= WATCH_EVERY {
            self.watch_dirty = false;
            self.last_watch = now;
            self.push_states();
        }
        if now - self.last_battery >= BATTERY_EVERY {
            self.last_battery = now;
            self.read_batteries();
        }
    }

    fn add(&mut self, id: SDL_JoystickID) {
        // SAFETY: SDL calls with an id SDL just reported.
        let (pad, key, name) = unsafe {
            let pad = SDL_OpenGamepad(id);
            if pad.is_null() {
                eprintln!("zircon-input: can't open pad {}: {}", id.0, sdl_error());
                return;
            }
            let mut guid = [0 as std::ffi::c_char; 40];
            SDL_GUIDToString(
                SDL_GetJoystickGUID(SDL_GetGamepadJoystick(pad)),
                guid.as_mut_ptr(),
                guid.len() as i32,
            );
            let serial = SDL_GetGamepadSerial(pad);
            let text = |p: *const std::ffi::c_char| {
                if p.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            let key = format!("{}/{}", text(guid.as_ptr()), text(serial));
            (pad, key, text(SDL_GetGamepadName(pad)))
        };
        let slot = self.slots.plug(&key);
        if !self.passthrough && !self.ensure_virtual(slot) {
            self.slots.unplug(slot);
            // SAFETY: closes the pad opened above.
            unsafe { SDL_CloseGamepad(pad) };
            return;
        }
        while self.last_out.len() <= slot {
            self.last_out.push(PadState::default());
            self.virt.push(None);
        }
        let kind = kind_of(pad);
        let (battery, charging) = battery_of(pad);
        eprintln!("zircon-input: player {} is {name} ({kind:?})", slot + 1);
        self.real.insert(
            id,
            Real {
                pad,
                slot,
                name,
                kind,
                battery,
                charging,
                state: PadState::default(),
                mouse: false,
                guide_since: None,
                guide_masked: false,
                dock_since: None,
                dock_dead: false,
                held_over: 0,
            },
        );
        self.announce_pads();
    }

    /// Makes the virtual pads up to `slot` (all that don't exist yet).
    fn ensure_virtual(&mut self, slot: usize) -> bool {
        while self.virt.len() <= slot {
            self.virt.push(None);
            self.last_out.push(PadState::default());
        }
        for i in 0..=slot {
            if self.virt[i].is_none() {
                match VirtualPad::create(i) {
                    Ok(v) => {
                        self.virt[i] = Some(v);
                        self.last_out[i] = PadState::default();
                    }
                    Err(e) => {
                        eprintln!(
                            "zircon-input: can't make a virtual pad (is /dev/uinput open to this user?): {e}"
                        );
                        return false;
                    }
                }
            }
        }
        true
    }

    fn remove(&mut self, id: SDL_JoystickID) {
        let Some(r) = self.real.remove(&id) else {
            return;
        };
        // SAFETY: closes the pad opened in `add`.
        unsafe { SDL_CloseGamepad(r.pad) };
        self.slots.unplug(r.slot);
        if r.mouse {
            self.mouse_released();
        }
        // Nothing stays pressed on the virtual pad.
        self.show(r.slot, &PadState::default());
        eprintln!(
            "zircon-input: player {} unplugged (its slot is kept)",
            r.slot + 1
        );
        self.announce_pads();
    }

    fn button(&mut self, id: SDL_JoystickID, b: SDL_GamepadButton, down: bool) {
        let Some(c) = control_of(b) else { return };
        let Some(r) = self.real.get_mut(&id) else {
            return;
        };
        r.state.set(c, down);
        r.held_over &= r.state.buttons;
        if self.combo.iter().all(|k| r.state.pressed(*k)) {
            if r.guide_since.is_none() && !r.guide_masked {
                r.guide_since = Some(Instant::now());
            }
        } else {
            r.guide_since = None;
            r.guide_masked = false;
        }
        // The dock button: a short press (released before the mouse-mode hold time) is a tap.
        let mut tapped = false;
        if self.dock_combo.iter().all(|k| r.state.pressed(*k)) {
            if r.dock_since.is_none() && !r.dock_dead {
                r.dock_since = Some(Instant::now());
            }
        } else {
            if let Some(t) = r.dock_since.take() {
                tapped = t.elapsed() < Duration::from_millis(mouse::HOLD_MS);
            }
            r.dock_dead = false;
        }
        let slot = r.slot;
        self.sync(slot);
        if tapped {
            eprintln!("zircon-input: player {} opened the dock", slot + 1);
            self.push(Event::Dock { slot }, |c| c.subscribed);
        }
    }

    fn axis(&mut self, id: SDL_JoystickID, axis: SDL_GamepadAxis, value: i16) {
        let Some(r) = self.real.get_mut(&id) else {
            return;
        };
        let s = &mut r.state;
        match axis {
            SDL_GAMEPAD_AXIS_LEFTX => s.lx = value,
            SDL_GAMEPAD_AXIS_LEFTY => s.ly = value,
            SDL_GAMEPAD_AXIS_RIGHTX => s.rx = value,
            SDL_GAMEPAD_AXIS_RIGHTY => s.ry = value,
            // SDL's triggers are 0..32767; the Xbox 360's are 0..255.
            SDL_GAMEPAD_AXIS_LEFT_TRIGGER => s.lt = (value.max(0) >> 7) as u8,
            SDL_GAMEPAD_AXIS_RIGHT_TRIGGER => s.rt = (value.max(0) >> 7) as u8,
            _ => return,
        }
        let slot = r.slot;
        self.sync(slot);
    }

    /// Brings `slot`'s virtual pad in line with its real pad (through the layout), or leaves it
    /// idle in mouse mode.
    fn sync(&mut self, slot: usize) {
        self.watch_dirty = true;
        let Some(r) = self.real.values().find(|r| r.slot == slot) else {
            return;
        };
        let out = if r.mouse || self.dock_open {
            PadState::default()
        } else {
            let mut s = r.state;
            s.buttons &= !r.held_over;
            if r.guide_masked {
                for k in &self.combo {
                    s.set(*k, false);
                }
            }
            translate(&s, r.kind == PadKind::Nintendo, &self.eff)
        };
        self.show(slot, &out);
    }

    fn sync_all(&mut self) {
        let slots: Vec<usize> = self.real.values().map(|r| r.slot).collect();
        for s in slots {
            self.sync(s);
        }
    }

    /// Makes virtual pad `slot` show `out`, sending only what changed.
    fn show(&mut self, slot: usize, out: &PadState) {
        let Some(Some(v)) = self.virt.get_mut(slot) else {
            return;
        };
        let last = &mut self.last_out[slot];
        for c in out.changed_buttons(last) {
            if let Some(code) = button_code(c) {
                v.button(code, out.pressed(c));
            }
        }
        let hat = |s: &PadState, neg: Control, pos: Control| {
            s.pressed(pos) as i32 - s.pressed(neg) as i32
        };
        let (hx, hy) = (
            hat(out, Control::Left, Control::Right),
            hat(out, Control::Up, Control::Down),
        );
        if hx != hat(last, Control::Left, Control::Right) {
            v.axis(uinput::ABS_HAT0X, hx);
        }
        if hy != hat(last, Control::Up, Control::Down) {
            v.axis(uinput::ABS_HAT0Y, hy);
        }
        for (code, new, old) in [
            (uinput::ABS_X, out.lx, last.lx),
            (uinput::ABS_Y, out.ly, last.ly),
            (uinput::ABS_RX, out.rx, last.rx),
            (uinput::ABS_RY, out.ry, last.ry),
            (uinput::ABS_Z, out.lt.into(), last.lt.into()),
            (uinput::ABS_RZ, out.rt.into(), last.rt.into()),
        ] {
            if new != old {
                v.axis(code, new.into());
            }
        }
        *last = *out;
    }

    /// Passes the games' rumble requests on to the real pads.
    fn rumble(&mut self) {
        for (slot, v) in self.virt.iter_mut().enumerate() {
            let Some(v) = v else { continue };
            for r in v.poll_rumble() {
                let Some(real) = self.real.values().find(|r| r.slot == slot) else {
                    continue;
                };
                let (strong, weak, ms) = match r {
                    Rumble::Play { strong, weak, ms } => (
                        strong,
                        weak,
                        if ms == 0 { OPEN_ENDED_RUMBLE_MS } else { ms },
                    ),
                    Rumble::Stop => (0, 0, 0),
                };
                // SAFETY: `real.pad` is an open pad.
                unsafe { SDL_RumbleGamepad(real.pad, strong, weak, ms) };
            }
        }
    }

    fn read_batteries(&mut self) {
        let mut changed = false;
        for r in self.real.values_mut() {
            let (b, c) = battery_of(r.pad);
            if (b, c) != (r.battery, r.charging) {
                (r.battery, r.charging) = (b, c);
                changed = true;
            }
        }
        if changed {
            self.announce_pads();
        }
    }

    // ---- mouse mode ----

    fn set_mouse(&mut self, slot: usize, on: bool) {
        if on && self.passthrough {
            // The game reads the real pad too: it can't be taken away from it.
            return;
        }
        let Some(r) = self.real.values_mut().find(|r| r.slot == slot) else {
            return;
        };
        if r.mouse == on {
            return;
        }
        r.mouse = on;
        // The buttons that did this are not the game's: wait for their release.
        r.guide_masked = self.combo.iter().all(|k| r.state.pressed(*k));
        if on {
            if self.mouse_dev.is_none() {
                match VirtualMouse::create() {
                    Ok(m) => self.mouse_dev = Some(m),
                    Err(e) => {
                        eprintln!("zircon-input: can't make the virtual mouse: {e}");
                        if let Some(r) = self.real.values_mut().find(|r| r.slot == slot) {
                            r.mouse = false;
                        }
                        return;
                    }
                }
            }
            if self.real.values().filter(|r| r.mouse).count() == 1 {
                // The first pad in: the pointer starts in the middle.
                self.pointer = Pointer::default();
                self.place_pointer(true);
            }
            self.last_step = Instant::now();
            eprintln!("zircon-input: player {} is a mouse", slot + 1);
        } else {
            self.mouse_released();
            eprintln!("zircon-input: player {} is a pad again", slot + 1);
        }
        self.sync(slot);
        self.announce_pads();
        let any = self.real.values().any(|r| r.mouse);
        self.push(Event::Mouse { on: any, slot }, |c| c.subscribed);
    }

    /// A pad left mouse mode (or went away): its clicks are let go.
    fn mouse_released(&mut self) {
        if !self.real.values().any(|r| r.mouse)
            && let Some(m) = &mut self.mouse_dev
        {
            if self.clicks.0 {
                m.button(uinput::BTN_LEFT, false);
            }
            if self.clicks.1 {
                m.button(uinput::BTN_RIGHT, false);
            }
            self.clicks = (false, false);
        }
    }

    /// Writes the pointer to the device when its whole-number position changed (or `force`).
    fn place_pointer(&mut self, force: bool) {
        let to = |v: f32| (v * uinput::MOUSE_RANGE as f32).round() as i32;
        let at = (to(self.pointer.x), to(self.pointer.y));
        if !force && at == self.pointer_out {
            return;
        }
        self.pointer_out = at;
        if let Some(m) = &mut self.mouse_dev {
            m.move_to(at.0, at.1);
        }
        let (x, y) = (self.pointer.x, self.pointer.y);
        self.push(Event::Pointer { x, y }, |c| c.subscribed);
    }

    fn step_mouse(&mut self, now: Instant) {
        if self.mouse_dev.is_none() || !self.real.values().any(|r| r.mouse) {
            return;
        }
        let dt = now - self.last_step;
        if dt < Duration::from_millis(mouse::STEP_MS) {
            return;
        }
        self.last_step = now;
        let aspect = self.screen.0 as f32 / self.screen.1.max(1) as f32;
        let (mut left, mut right) = (false, false);
        let (mut down, mut across) = (0, 0);
        for r in self.real.values().filter(|r| r.mouse) {
            let (l, rt) = mouse::clicks(&r.state);
            (left, right) = (left || l, right || rt);
            let (d, a) = self.pointer.step(&r.state, dt.as_secs_f32(), aspect);
            (down, across) = (down + d, across + a);
        }
        self.place_pointer(false);
        if let Some(m) = &mut self.mouse_dev {
            if left != self.clicks.0 {
                m.button(uinput::BTN_LEFT, left);
            }
            if right != self.clicks.1 {
                m.button(uinput::BTN_RIGHT, right);
            }
            m.scroll(down, across);
        }
        self.clicks = (left, right);
    }

    // ---- the socket ----

    fn push(&mut self, ev: Event, to: impl Fn(&control::Conn) -> bool) {
        if let Some(s) = &mut self.server {
            s.push(&ev, to);
        }
    }

    fn pads_info(&self) -> Vec<PadInfo> {
        let mut pads: Vec<PadInfo> = self
            .real
            .values()
            .map(|r| PadInfo {
                slot: r.slot,
                name: r.name.clone(),
                kind: r.kind,
                battery: r.battery,
                charging: r.charging,
                mouse: r.mouse,
            })
            .collect();
        pads.sort_by_key(|p| p.slot);
        pads
    }

    fn announce_pads(&mut self) {
        let pads = self.pads_info();
        self.push(Event::Pads { pads }, |c| c.subscribed);
    }

    fn push_states(&mut self) {
        let watched: Vec<usize> = self
            .server
            .iter()
            .flat_map(|s| s.conns.iter().filter_map(|c| c.watch))
            .collect();
        for slot in watched {
            let Some(r) = self.real.values().find(|r| r.slot == slot) else {
                continue;
            };
            let s = r.state;
            let ev = Event::State {
                slot,
                buttons: s.pressed_list(),
                lt: s.lt,
                rt: s.rt,
                lx: s.lx,
                ly: s.ly,
                rx: s.rx,
                ry: s.ry,
            };
            self.push(ev, |c| c.watch == Some(slot));
        }
    }

    fn serve(&mut self) {
        let Some(server) = &mut self.server else {
            return;
        };
        let (incoming, closed) = server.poll();
        for id in closed {
            if self.games.iter().any(|(c, _)| *c == id) {
                self.games.retain(|(c, _)| *c != id);
                self.game_changed(false);
            }
        }
        for item in incoming {
            match item {
                Incoming::Request(id, req) => {
                    let reply = self.request(id, req);
                    if let Some(s) = &mut self.server {
                        s.reply(id, &reply);
                    }
                }
                Incoming::Bad(id, e) => {
                    if let Some(s) = &mut self.server {
                        s.reply(id, &json!({"ok": false, "error": e}));
                    }
                }
            }
        }
    }

    fn status(&self) -> Value {
        json!({
            "ok": true,
            "pads": self.pads_info(),
            "game": self.games.last().map(|g| &g.1),
            "passthrough": self.passthrough,
            "mouse": self.real.values().any(|r| r.mouse),
        })
    }

    fn request(&mut self, conn: u64, req: Request) -> Value {
        let ok = json!({"ok": true});
        match req {
            Request::Pads => json!({"ok": true, "pads": self.pads_info()}),
            Request::Status => self.status(),
            Request::Subscribe => {
                if let Some(c) = self.server.as_mut().and_then(|s| s.conn(conn)) {
                    c.subscribed = true;
                }
                self.status()
            }
            Request::Watch { slot } => {
                if let Some(c) = self.server.as_mut().and_then(|s| s.conn(conn)) {
                    c.watch = slot;
                }
                self.watch_dirty = true;
                ok
            }
            Request::Game { id } => {
                self.games.retain(|(c, _)| *c != conn);
                if let Some(id) = id {
                    self.games.push((conn, id));
                }
                self.game_changed(true);
                json!({"ok": true, "passthrough": self.passthrough})
            }
            Request::Layout { game } => json!({
                "ok": true,
                "layout": self.layouts.games.get(&game).cloned().unwrap_or_default(),
            }),
            Request::SetLayout { game, layout } => {
                self.layouts.games.insert(game, layout);
                self.layouts_changed()
            }
            Request::ResetLayout { game } => {
                self.layouts.games.remove(&game);
                self.layouts_changed()
            }
            Request::Settings => json!({"ok": true, "settings": self.layouts.global}),
            Request::SetSettings { mut settings } => {
                settings.deadzone_left = settings.deadzone_left.clamp(0.0, 0.5);
                settings.deadzone_right = settings.deadzone_right.clamp(0.0, 0.5);
                self.layouts.global = settings;
                self.layouts_changed()
            }
            Request::SwapPlayers { a, b } => {
                if a == b || a >= self.virt.len() || b >= self.virt.len() {
                    return json!({"ok": false, "error": "no such player"});
                }
                self.slots.swap(a, b);
                for r in self.real.values_mut() {
                    if r.slot == a {
                        r.slot = b;
                    } else if r.slot == b {
                        r.slot = a;
                    }
                }
                // Each virtual pad is let go, then shows its new pad.
                for s in [a, b] {
                    self.show(s, &PadState::default());
                    self.sync(s);
                }
                self.announce_pads();
                ok
            }
            Request::Mouse { slot, on } => {
                self.set_mouse(slot, on);
                ok
            }
            Request::Dock { open } => {
                if self.dock_open != open {
                    self.dock_open = open;
                    if !open {
                        for r in self.real.values_mut() {
                            r.held_over = r.state.buttons;
                        }
                    }
                    self.sync_all();
                }
                ok
            }
            Request::Screen { w, h } => {
                if w > 0 && h > 0 {
                    self.screen = (w, h);
                }
                ok
            }
        }
    }

    /// The running game changed (started, ended, or its connection closed). `announce`: tell
    /// subscribers (always, but a start is the only moment passthrough is decided).
    fn game_changed(&mut self, announce: bool) {
        let game = self.games.last().map(|g| g.1.clone());
        if game.is_none() && self.dock_open {
            self.dock_open = false;
        }
        self.eff = self.layouts.effective(game.as_deref());
        let passthrough = self.eff.passthrough;
        if passthrough != self.passthrough {
            self.set_passthrough(passthrough);
        }
        self.sync_all();
        if announce || game.is_none() {
            self.push(
                Event::Game {
                    id: game,
                    passthrough: self.passthrough,
                },
                |c| c.subscribed,
            );
        }
    }

    /// A passthrough game takes the virtual pads away (it reads the real pads itself); the end
    /// of the game brings them back.
    fn set_passthrough(&mut self, on: bool) {
        self.passthrough = on;
        if on {
            let slots: Vec<usize> = self
                .real
                .values()
                .filter(|r| r.mouse)
                .map(|r| r.slot)
                .collect();
            for s in slots {
                self.set_mouse(s, false);
            }
            for v in &mut self.virt {
                *v = None;
            }
            eprintln!("zircon-input: passthrough game: virtual pads removed");
        } else {
            let n = self.virt.len();
            if n > 0 {
                self.ensure_virtual(n - 1);
            }
            eprintln!("zircon-input: virtual pads back");
        }
    }

    /// The layouts changed: keep them, apply them to the running game, answer.
    fn layouts_changed(&mut self) -> Value {
        if let Err(e) = self.layouts.save(&self.layouts_path) {
            eprintln!(
                "zircon-input: can't save {}: {e}",
                self.layouts_path.display()
            );
            return json!({"ok": false, "error": format!("can't save the layouts: {e}")});
        }
        let game = self.games.last().map(|g| g.1.clone());
        let was = self.passthrough;
        self.eff = self.layouts.effective(game.as_deref());
        // Whether the running game gets virtual pads is decided when it starts.
        self.eff.passthrough = was;
        self.sync_all();
        json!({"ok": true})
    }
}
