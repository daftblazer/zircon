//! A virtual Xbox 360 pad on /dev/uinput, with force feedback (rumble) coming back from the game.
//!
//! The device looks like what the kernel's `xpad` driver makes of a wired Xbox 360 pad (button
//! codes, axis ranges, hat D-pad), under the console's own vendor/product id. Layout and ioctl
//! numbers are the kernel's uapi (`linux/uinput.h`, `linux/input.h`) for 64-bit Linux.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

use zircon_input::{VIRTUAL_NAME, VIRTUAL_PRODUCT, VIRTUAL_VENDOR};

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const EV_FF: u16 = 0x15;
const EV_UINPUT: u16 = 0x0101;
const UI_FF_UPLOAD: u16 = 1;
const UI_FF_ERASE: u16 = 2;
const FF_RUMBLE: u16 = 0x50;
const FF_GAIN: u16 = 0x60;
const BUS_USB: u16 = 3;
/// Effects a game may keep uploaded at once (the real pad's driver offers one or a few).
const FF_EFFECTS_MAX: u32 = 16;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_Z: u16 = 0x02;
pub const ABS_RX: u16 = 0x03;
pub const ABS_RY: u16 = 0x04;
pub const ABS_RZ: u16 = 0x05;
pub const ABS_HAT0X: u16 = 0x10;
pub const ABS_HAT0Y: u16 = 0x11;

/// The pad's buttons, as xpad numbers them (`BTN_X` is 0x133, `BTN_Y` 0x134).
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
/// The mouse's absolute axes run 0..=this over the whole output.
pub const MOUSE_RANGE: i32 = 32767;
/// The device name of the virtual mouse.
pub const MOUSE_NAME: &str = "Zircon Virtual Mouse";
pub const BTN_A: u16 = 0x130;
pub const BTN_B: u16 = 0x131;
pub const BTN_X: u16 = 0x133;
pub const BTN_Y: u16 = 0x134;
pub const BTN_TL: u16 = 0x136;
pub const BTN_TR: u16 = 0x137;
pub const BTN_SELECT: u16 = 0x13a;
pub const BTN_START: u16 = 0x13b;
pub const BTN_MODE: u16 = 0x13c;
pub const BTN_THUMBL: u16 = 0x13d;
pub const BTN_THUMBR: u16 = 0x13e;
const BUTTONS: [u16; 11] = [
    BTN_A, BTN_B, BTN_X, BTN_Y, BTN_TL, BTN_TR, BTN_SELECT, BTN_START, BTN_MODE, BTN_THUMBL,
    BTN_THUMBR,
];

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputEvent {
    sec: i64,
    usec: i64,
    kind: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
struct UinputAbsSetup {
    code: u16,
    absinfo: AbsInfo,
}

/// `struct ff_effect`: the effect union (32 bytes, 8-aligned) starts with a rumble effect's two
/// magnitudes.
#[repr(C)]
#[derive(Clone, Copy)]
struct FfEffect {
    kind: u16,
    id: i16,
    direction: u16,
    trigger: [u16; 2],
    replay_length: u16,
    replay_delay: u16,
    /// Padding to the union's 8-byte alignment.
    _pad: u16,
    strong: u16,
    weak: u16,
    rest: [u8; 28],
}

#[repr(C)]
struct UinputFfUpload {
    request_id: u32,
    retval: i32,
    effect: FfEffect,
    old: FfEffect,
}

#[repr(C)]
struct UinputFfErase {
    request_id: u32,
    retval: i32,
    effect_id: u32,
}

const fn ioc(dir: u32, nr: u32, size: usize) -> libc::c_ulong {
    ((dir << 30) | ((size as u32) << 16) | ((b'U' as u32) << 8) | nr) as libc::c_ulong
}
const fn io(nr: u32) -> libc::c_ulong {
    ioc(0, nr, 0)
}
const fn iow<T>(nr: u32) -> libc::c_ulong {
    ioc(1, nr, size_of::<T>())
}
const fn iowr<T>(nr: u32) -> libc::c_ulong {
    ioc(3, nr, size_of::<T>())
}

const UI_DEV_CREATE: libc::c_ulong = io(1);
const UI_DEV_DESTROY: libc::c_ulong = io(2);
const UI_DEV_SETUP: libc::c_ulong = iow::<UinputSetup>(3);
const UI_ABS_SETUP: libc::c_ulong = iow::<UinputAbsSetup>(4);
const UI_SET_EVBIT: libc::c_ulong = iow::<libc::c_int>(100);
const UI_SET_KEYBIT: libc::c_ulong = iow::<libc::c_int>(101);
const UI_SET_RELBIT: libc::c_ulong = iow::<libc::c_int>(102);
const UI_SET_ABSBIT: libc::c_ulong = iow::<libc::c_int>(103);
const UI_SET_FFBIT: libc::c_ulong = iow::<libc::c_int>(107);
const UI_BEGIN_FF_UPLOAD: libc::c_ulong = iowr::<UinputFfUpload>(200);
const UI_END_FF_UPLOAD: libc::c_ulong = iow::<UinputFfUpload>(201);
const UI_BEGIN_FF_ERASE: libc::c_ulong = iowr::<UinputFfErase>(202);
const UI_END_FF_ERASE: libc::c_ulong = iow::<UinputFfErase>(203);

fn ioctl<T>(file: &File, request: libc::c_ulong, arg: &T) -> io::Result<()> {
    // SAFETY: `arg` is a live, correctly laid out struct for this request.
    let r = unsafe { libc::ioctl(file.as_raw_fd(), request, arg as *const T) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn ioctl_int(file: &File, request: libc::c_ulong, arg: libc::c_int) -> io::Result<()> {
    // SAFETY: the request takes its argument by value.
    let r = unsafe { libc::ioctl(file.as_raw_fd(), request, arg) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Writes events and a closing sync in one write.
fn write_events(file: &mut File, events: &[(u16, u16, i32)]) {
    let mut batch: Vec<InputEvent> = events
        .iter()
        .map(|&(kind, code, value)| InputEvent {
            kind,
            code,
            value,
            ..Default::default()
        })
        .collect();
    batch.push(InputEvent {
        kind: EV_SYN,
        ..Default::default()
    });
    // SAFETY: InputEvent is plain data; the slice is viewed as its bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(batch.as_ptr().cast::<u8>(), size_of_val(batch.as_slice()))
    };
    if let Err(e) = file.write_all(bytes) {
        eprintln!("zircon-input: writing to a virtual device: {e}");
    }
}

/// What the game asked of the pad's motors.
#[derive(Debug, PartialEq, Eq)]
pub enum Rumble {
    /// Start effect with these magnitudes (0..=65535) for this long (ms; 0 = until stopped).
    Play {
        strong: u16,
        weak: u16,
        ms: u32,
    },
    Stop,
}

pub struct VirtualPad {
    file: File,
    /// Uploaded rumble effects by id: (strong, weak, length ms).
    effects: [Option<(u16, u16, u16)>; FF_EFFECTS_MAX as usize],
    /// The game's overall gain (0..=65535).
    gain: u32,
    /// The effect now playing.
    active: Option<i32>,
}

impl VirtualPad {
    pub fn create(slot: usize) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")?;
        ioctl_int(&file, UI_SET_EVBIT, EV_KEY as i32)?;
        ioctl_int(&file, UI_SET_EVBIT, EV_ABS as i32)?;
        ioctl_int(&file, UI_SET_EVBIT, EV_FF as i32)?;
        for b in BUTTONS {
            ioctl_int(&file, UI_SET_KEYBIT, b as i32)?;
        }
        ioctl_int(&file, UI_SET_FFBIT, FF_RUMBLE as i32)?;
        ioctl_int(&file, UI_SET_FFBIT, FF_GAIN as i32)?;
        // xpad's ranges: sticks 16 bit with a little fuzz and flat, triggers 8 bit, hat -1..1.
        let abs = |code, minimum, maximum, fuzz, flat| {
            ioctl_int(&file, UI_SET_ABSBIT, code as i32)?;
            ioctl(
                &file,
                UI_ABS_SETUP,
                &UinputAbsSetup {
                    code,
                    absinfo: AbsInfo {
                        value: 0,
                        minimum,
                        maximum,
                        fuzz,
                        flat,
                        resolution: 0,
                    },
                },
            )
        };
        for code in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
            abs(code, -32768, 32767, 16, 128)?;
        }
        for code in [ABS_Z, ABS_RZ] {
            abs(code, 0, 255, 0, 0)?;
        }
        for code in [ABS_HAT0X, ABS_HAT0Y] {
            abs(code, -1, 1, 0, 0)?;
        }
        let mut name = [0u8; 80];
        let label = format!("{VIRTUAL_NAME} {}", slot + 1);
        name[..label.len()].copy_from_slice(label.as_bytes());
        ioctl(
            &file,
            UI_DEV_SETUP,
            &UinputSetup {
                id: InputId {
                    bustype: BUS_USB,
                    vendor: VIRTUAL_VENDOR,
                    product: VIRTUAL_PRODUCT,
                    version: 1,
                },
                name,
                ff_effects_max: FF_EFFECTS_MAX,
            },
        )?;
        ioctl_int(&file, UI_DEV_CREATE, 0)?;
        Ok(VirtualPad {
            file,
            effects: [None; FF_EFFECTS_MAX as usize],
            gain: 0xffff,
            active: None,
        })
    }

    /// Sends one event and its sync in a single write.
    pub fn send(&mut self, kind: u16, code: u16, value: i32) {
        write_events(&mut self.file, &[(kind, code, value)]);
    }

    pub fn button(&mut self, code: u16, down: bool) {
        self.send(EV_KEY, code, down as i32);
    }

    pub fn axis(&mut self, code: u16, value: i32) {
        self.send(EV_ABS, code, value);
    }

    /// Reads what the game did to the pad's motors since the last call: effect uploads and
    /// erases are answered here, plays and stops are returned.
    pub fn poll_rumble(&mut self) -> Vec<Rumble> {
        let mut out = Vec::new();
        loop {
            let mut ev = InputEvent::default();
            // SAFETY: reads at most one event's bytes into `ev`.
            let n = unsafe {
                libc::read(
                    self.file.as_raw_fd(),
                    (&raw mut ev).cast(),
                    size_of::<InputEvent>(),
                )
            };
            if n != size_of::<InputEvent>() as isize {
                return out;
            }
            match (ev.kind, ev.code) {
                (EV_UINPUT, UI_FF_UPLOAD) => self.upload(ev.value as u32),
                (EV_UINPUT, UI_FF_ERASE) => {
                    if let Some(r) = self.erase(ev.value as u32) {
                        out.push(r);
                    }
                }
                (EV_FF, FF_GAIN) => self.gain = ev.value.clamp(0, 0xffff) as u32,
                (EV_FF, id) if (id as usize) < self.effects.len() => {
                    if let Some(r) = self.play(id, ev.value) {
                        out.push(r);
                    }
                }
                _ => {}
            }
        }
    }

    fn upload(&mut self, request_id: u32) {
        // SAFETY: all-zero is a valid value of these plain structs.
        let mut up: UinputFfUpload = unsafe { std::mem::zeroed() };
        up.request_id = request_id;
        // SAFETY: the request fills `up` in place.
        unsafe { libc::ioctl(self.file.as_raw_fd(), UI_BEGIN_FF_UPLOAD, &raw mut up) };
        let id = up.effect.id;
        up.retval = if up.effect.kind == FF_RUMBLE && (0..FF_EFFECTS_MAX as i16).contains(&id) {
            self.effects[id as usize] =
                Some((up.effect.strong, up.effect.weak, up.effect.replay_length));
            0
        } else {
            -libc::EINVAL
        };
        let _ = ioctl(&self.file, UI_END_FF_UPLOAD, &up);
    }

    fn erase(&mut self, request_id: u32) -> Option<Rumble> {
        let mut er = UinputFfErase {
            request_id,
            retval: 0,
            effect_id: 0,
        };
        // SAFETY: the request fills `er` in place.
        unsafe { libc::ioctl(self.file.as_raw_fd(), UI_BEGIN_FF_ERASE, &raw mut er) };
        let id = er.effect_id as usize;
        if let Some(slot) = self.effects.get_mut(id) {
            *slot = None;
        }
        let _ = ioctl(&self.file, UI_END_FF_ERASE, &er);
        (self.active == Some(id as i32)).then(|| {
            self.active = None;
            Rumble::Stop
        })
    }

    fn play(&mut self, id: u16, value: i32) -> Option<Rumble> {
        if value == 0 {
            return (self.active == Some(id as i32)).then(|| {
                self.active = None;
                Rumble::Stop
            });
        }
        let (strong, weak, ms) = self.effects[id as usize]?;
        self.active = Some(id as i32);
        let scale = |m: u16| (u32::from(m) * self.gain / 0xffff) as u16;
        Some(Rumble::Play {
            strong: scale(strong),
            weak: scale(weak),
            ms: ms.into(),
        })
    }
}

impl Drop for VirtualPad {
    fn drop(&mut self) {
        let _ = ioctl_int(&self.file, UI_DEV_DESTROY, 0);
    }
}

/// The virtual mouse of mouse mode: an absolute pointer (it spans the whole output, so the
/// service knows where the pointer is), two buttons and a wheel.
pub struct VirtualMouse {
    file: File,
}

impl VirtualMouse {
    pub fn create() -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")?;
        ioctl_int(&file, UI_SET_EVBIT, EV_KEY as i32)?;
        ioctl_int(&file, UI_SET_EVBIT, EV_REL as i32)?;
        ioctl_int(&file, UI_SET_EVBIT, EV_ABS as i32)?;
        for b in [BTN_LEFT, BTN_RIGHT] {
            ioctl_int(&file, UI_SET_KEYBIT, b as i32)?;
        }
        for r in [REL_WHEEL, REL_HWHEEL] {
            ioctl_int(&file, UI_SET_RELBIT, r as i32)?;
        }
        for code in [ABS_X, ABS_Y] {
            ioctl_int(&file, UI_SET_ABSBIT, code as i32)?;
            ioctl(
                &file,
                UI_ABS_SETUP,
                &UinputAbsSetup {
                    code,
                    absinfo: AbsInfo {
                        value: MOUSE_RANGE / 2,
                        minimum: 0,
                        maximum: MOUSE_RANGE,
                        fuzz: 0,
                        flat: 0,
                        resolution: 0,
                    },
                },
            )?;
        }
        let mut name = [0u8; 80];
        name[..MOUSE_NAME.len()].copy_from_slice(MOUSE_NAME.as_bytes());
        ioctl(
            &file,
            UI_DEV_SETUP,
            &UinputSetup {
                id: InputId {
                    bustype: BUS_USB,
                    vendor: VIRTUAL_VENDOR,
                    // Not the pad's product id: SDL must not take it for a pad.
                    product: VIRTUAL_PRODUCT + 1,
                    version: 1,
                },
                name,
                ff_effects_max: 0,
            },
        )?;
        ioctl_int(&file, UI_DEV_CREATE, 0)?;
        Ok(VirtualMouse { file })
    }

    /// Puts the pointer at `x`, `y` (0..=MOUSE_RANGE).
    pub fn move_to(&mut self, x: i32, y: i32) {
        write_events(&mut self.file, &[(EV_ABS, ABS_X, x), (EV_ABS, ABS_Y, y)]);
    }

    pub fn button(&mut self, code: u16, down: bool) {
        write_events(&mut self.file, &[(EV_KEY, code, down as i32)]);
    }

    /// Wheel notches: `down` (positive scrolls down the page) and `right`.
    pub fn scroll(&mut self, down: i32, right: i32) {
        let mut ev = Vec::new();
        if down != 0 {
            // REL_WHEEL is positive away from the user: up the page.
            ev.push((EV_REL, REL_WHEEL, -down));
        }
        if right != 0 {
            ev.push((EV_REL, REL_HWHEEL, right));
        }
        if !ev.is_empty() {
            write_events(&mut self.file, &ev);
        }
    }
}

impl Drop for VirtualMouse {
    fn drop(&mut self) {
        let _ = ioctl_int(&self.file, UI_DEV_DESTROY, 0);
    }
}
