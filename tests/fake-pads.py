#!/usr/bin/env python3
"""Fake "real" gamepads on /dev/uinput for tests/input-test.sh: Xbox 360 pads that advertise
rumble (FF_RUMBLE) and log what the game side sends them. Needs python-evdev and write access to
/dev/uinput. Commands, one per line, on a FIFO:

    plug <n> <kind>          kind: x360 (045e:028e), x360w (045e:02a1, another pad model) or
                             pro (057e:2009, a Nintendo pad)
    unplug <n>
    ev <n> <type> <code> <value>     one evdev event and its sync
    burst <n> <count>        <count> button presses on pad n, timing each one until it shows up
                             on the virtual pad of the same player (input-to-uinput latency)

Answers go to the log file: `plugged n`, `unplugged n`, `rumble n strong weak`, `rumble n stop`,
`latency median_us max_us count`.
Usage: fake-pads.py <fifo> <log>
"""
import os
import selectors
import statistics
import sys
import time

import evdev
from evdev import AbsInfo, UInput, ecodes as e

KINDS = {"x360": (0x045E, 0x028E, "Microsoft X-Box 360 pad"),
         "x360w": (0x045E, 0x02A1, "Xbox 360 Wireless Receiver"),
         "pro": (0x057E, 0x2009, "Nintendo Switch Pro Controller")}
VIRTUAL = (0x28DE, 0x11FF)

stick = AbsInfo(0, -32768, 32767, 16, 128, 0)
trigger = AbsInfo(0, 0, 255, 0, 0, 0)
hat = AbsInfo(0, -1, 1, 0, 0, 0)
CAPS = {
    e.EV_KEY: [e.BTN_A, e.BTN_B, e.BTN_X, e.BTN_Y, e.BTN_TL, e.BTN_TR, e.BTN_SELECT, e.BTN_START,
               e.BTN_THUMBL, e.BTN_THUMBR],
    e.EV_ABS: [(e.ABS_X, stick), (e.ABS_Y, stick), (e.ABS_RX, stick), (e.ABS_RY, stick),
               (e.ABS_Z, trigger), (e.ABS_RZ, trigger), (e.ABS_HAT0X, hat), (e.ABS_HAT0Y, hat)],
    e.EV_FF: [e.FF_RUMBLE, e.FF_GAIN],
}

log = open(sys.argv[2], "a", buffering=1)
pads = {}
sel = selectors.DefaultSelector()


def say(text):
    log.write(text + "\n")


def plug(n, kind):
    vid, pid, name = KINDS[kind]
    ui = UInput(CAPS, name=name, vendor=vid, product=pid, version=0x110, bustype=e.BUS_USB, max_effects=16)
    os.set_blocking(ui.fd, False)
    pads[n] = {"ui": ui, "effects": {}}
    sel.register(ui.fd, selectors.EVENT_READ, n)
    say(f"plugged {n}")


def unplug(n):
    pad = pads.pop(n)
    sel.unregister(pad["ui"].fd)
    pad["ui"].close()
    say(f"unplugged {n}")


def feed(n):
    """Rumble requests from the game side."""
    pad = pads[n]
    ui = pad["ui"]
    while True:
        try:
            ev = ui.read_one()
        except BlockingIOError:
            return
        if ev is None:
            return
        if ev.type == e.EV_UINPUT and ev.code == e.UI_FF_UPLOAD:
            up = ui.begin_upload(ev.value)
            rumble = up.effect.u.ff_rumble_effect
            pad["effects"][up.effect.id] = (rumble.strong_magnitude, rumble.weak_magnitude)
            up.retval = 0
            ui.end_upload(up)
        elif ev.type == e.EV_UINPUT and ev.code == e.UI_FF_ERASE:
            er = ui.begin_erase(ev.value)
            pad["effects"].pop(er.effect_id, None)
            er.retval = 0
            ui.end_erase(er)
        elif ev.type == e.EV_FF and ev.code < 0x60:
            if ev.value:
                strong, weak = pad["effects"].get(ev.code, (0, 0))
                say(f"rumble {n} {strong} {weak}")
            else:
                say(f"rumble {n} stop")


def virtual_pad(n):
    """The virtual pad of player n (names end in the slot number)."""
    for path in evdev.list_devices():
        d = evdev.InputDevice(path)
        if (d.info.vendor, d.info.product) == VIRTUAL and d.name.endswith(f" {n}"):
            return d
        d.close()
    return None


def burst(n, count):
    v = virtual_pad(n)
    if v is None:
        say("latency none")
        return
    os.set_blocking(v.fd, False)
    ui = pads[n]["ui"]
    times = []
    for i in range(count * 2):
        down = i % 2 == 0
        t0 = time.time()
        ui.write(e.EV_KEY, e.BTN_A, 1 if down else 0)
        ui.syn()
        deadline = t0 + 1
        got = None
        while got is None and time.time() < deadline:
            try:
                for ev in v.read():
                    if ev.type == e.EV_KEY and ev.code == e.BTN_A and ev.value == (1 if down else 0):
                        got = ev.timestamp()
            except BlockingIOError:
                time.sleep(0.0002)
        if got is not None:
            times.append((got - t0) * 1e6)
        time.sleep(0.01)
    v.close()
    if times:
        say(f"latency {statistics.median(times):.0f} {max(times):.0f} {len(times)}")
    else:
        say("latency none")


def command(line):
    w = line.split()
    if not w:
        return
    if w[0] == "plug":
        plug(int(w[1]), w[2])
    elif w[0] == "unplug":
        unplug(int(w[1]))
    elif w[0] == "ev":
        ui = pads[int(w[1])]["ui"]
        ui.write(int(w[2]), int(w[3]), int(w[4]))
        ui.syn()
    elif w[0] == "burst":
        burst(int(w[1]), int(w[2]))


fifo_fd = os.open(sys.argv[1], os.O_RDWR | os.O_NONBLOCK)
sel.register(fifo_fd, selectors.EVENT_READ, "fifo")
buf = b""
try:
    while True:
        for key, _ in sel.select(timeout=1):
            if key.data == "fifo":
                buf += os.read(fifo_fd, 4096)
                while b"\n" in buf:
                    line, buf = buf.split(b"\n", 1)
                    command(line.decode())
            elif key.data in pads:
                feed(key.data)
except KeyboardInterrupt:
    pass
finally:
    for n in list(pads):
        unplug(n)
