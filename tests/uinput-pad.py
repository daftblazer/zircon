#!/usr/bin/env python3
"""A virtual Xbox 360 pad (uinput) for tests, seen by SDL and by evdev readers (gilrs) alike,
as a real controller is. Reads commands from a FIFO, one per line:

    press <button>                 a b x y start back lb rb up down left right
    hold <button>[+<button>] <s>   e.g. hold back+start 1.3

Needs write access to /dev/uinput (a desktop session's user usually has it) and python-evdev.
Usage: uinput-pad.py <fifo>
"""
import sys
import time

from evdev import AbsInfo, UInput, ecodes as e

BUTTONS = {
    "a": e.BTN_SOUTH, "b": e.BTN_EAST, "x": e.BTN_WEST, "y": e.BTN_NORTH,
    "lb": e.BTN_TL, "rb": e.BTN_TR, "back": e.BTN_SELECT, "start": e.BTN_START,
}
HAT = {"up": (e.ABS_HAT0Y, -1), "down": (e.ABS_HAT0Y, 1), "left": (e.ABS_HAT0X, -1), "right": (e.ABS_HAT0X, 1)}

stick = AbsInfo(0, -32768, 32767, 16, 128, 0)
trigger = AbsInfo(0, 0, 255, 0, 0, 0)
hat = AbsInfo(0, -1, 1, 0, 0, 0)
caps = {
    e.EV_KEY: list(BUTTONS.values()) + [e.BTN_MODE, e.BTN_THUMBL, e.BTN_THUMBR],
    e.EV_ABS: [(e.ABS_X, stick), (e.ABS_Y, stick), (e.ABS_RX, stick), (e.ABS_RY, stick),
               (e.ABS_Z, trigger), (e.ABS_RZ, trigger), (e.ABS_HAT0X, hat), (e.ABS_HAT0Y, hat)],
}
pad = UInput(caps, name="Microsoft X-Box 360 pad", vendor=0x045E, product=0x028E, version=0x110, bustype=e.BUS_USB)


def set_button(name, down):
    if name in HAT:
        axis, value = HAT[name]
        pad.write(e.EV_ABS, axis, value if down else 0)
    elif name in BUTTONS:
        pad.write(e.EV_KEY, BUTTONS[name], 1 if down else 0)
    pad.syn()


def run(line):
    words = line.split()
    if not words:
        return
    if words[0] == "press" and len(words) == 2:
        set_button(words[1], True)
        time.sleep(0.09)
        set_button(words[1], False)
        time.sleep(0.15)
    elif words[0] == "hold" and len(words) == 3:
        names = words[1].split("+")
        for n in names:
            set_button(n, True)
            time.sleep(0.03)
        time.sleep(float(words[2]))
        for n in names:
            set_button(n, False)
        time.sleep(0.15)


try:
    while True:
        with open(sys.argv[1]) as f:
            for line in f:
                run(line)
except KeyboardInterrupt:
    pass
finally:
    pad.close()
