#!/usr/bin/env python3
"""The evdev checks of tests/input-test.sh, driving tests/fake-pads.py through its FIFO
(two fake pads, plugged as players 1 and 2) against a running zircon-input.
Prints `ok <name>` / `FAIL <name>`; the exit status is the number of failures.
Usage: input-check.py <fifo> <fake-pads log>
"""
import select
import sys
import time

import evdev
from evdev import ecodes as e, ff

FIFO, LOG = sys.argv[1], sys.argv[2]
VIRTUAL = (0x28DE, 0x11FF)
fails = 0


def check(name, ok, extra=""):
    global fails
    print(("ok   " if ok else "FAIL ") + name + (f"  ({extra})" if extra else ""), flush=True)
    fails += not ok


def cmd(line):
    with open(FIFO, "w") as f:
        f.write(line + "\n")


def virtual_pads():
    pads = {}
    for path in evdev.list_devices():
        d = evdev.InputDevice(path)
        if (d.info.vendor, d.info.product) == VIRTUAL:
            pads[int(d.name.rsplit(" ", 1)[1])] = d
        else:
            d.close()
    return pads


def events(dev, secs=0.5):
    """Everything the pad reports in the next `secs`, minus syncs."""
    out = []
    end = time.time() + secs
    while time.time() < end:
        if select.select([dev.fd], [], [], 0.05)[0]:
            out += [(ev.type, ev.code, ev.value) for ev in dev.read() if ev.type != e.EV_SYN]
    return out


def log_lines():
    return open(LOG).read().splitlines()


def drain(pads):
    for d in pads.values():
        events(d, 0.1)


def reaches(pads, n, ev, name):
    """Event `ev` (type, code, value) sent on fake pad n shows up on virtual pad n only."""
    drain(pads)
    cmd(f"ev {n} {ev[0]} {ev[1]} {ev[2]}")
    got = {k: events(d, 0.3) for k, d in pads.items()}
    check(name, got[n] == [ev] and all(not v for k, v in got.items() if k != n), str(got))


pads = virtual_pads()
check("exactly two virtual pads", sorted(pads) == [1, 2], str(sorted(pads)))
if sorted(pads) != [1, 2]:
    sys.exit(1)

for n in (1, 2):
    reaches(pads, n, (e.EV_KEY, e.BTN_B, 1), f"button on pad {n} arrives on virtual pad {n}")
    cmd(f"ev {n} {e.EV_KEY} {e.BTN_B} 0")
    reaches(pads, n, (e.EV_ABS, e.ABS_RX, 20000), f"stick on pad {n} arrives on virtual pad {n}")
    cmd(f"ev {n} {e.EV_ABS} {e.ABS_RX} 0")
    reaches(pads, n, (e.EV_ABS, e.ABS_Z, 255), f"trigger on pad {n} arrives on virtual pad {n}")
    cmd(f"ev {n} {e.EV_ABS} {e.ABS_Z} 0")
    reaches(pads, n, (e.EV_ABS, e.ABS_HAT0X, 1), f"d-pad on pad {n} arrives on virtual pad {n}")
    cmd(f"ev {n} {e.EV_ABS} {e.ABS_HAT0X} 0")
    drain(pads)

# Unplug both, plug them back in the other order: each keeps its slot, no virtual pad goes away.
paths_before = {k: d.path for k, d in pads.items()}
cmd("unplug 1")
cmd("unplug 2")
time.sleep(0.5)
check("the virtual pads stay when the real ones go", all(
    __import__("os").path.exists(p) for p in paths_before.values()) and sorted(virtual_pads()) == [1, 2])
cmd("plug 2 x360w")
time.sleep(0.6)
cmd("plug 1 x360")
time.sleep(0.8)
now = virtual_pads()
check("still exactly two virtual pads after replug", sorted(now) == [1, 2])
check("the virtual pads are the same devices", {k: d.path for k, d in now.items()} == paths_before)
pads = now
reaches(pads, 1, (e.EV_KEY, e.BTN_Y, 1), "replugged pad 1 keeps slot 1")
cmd(f"ev 1 {e.EV_KEY} {e.BTN_Y} 0")
reaches(pads, 2, (e.EV_KEY, e.BTN_Y, 1), "replugged pad 2 keeps slot 2")
cmd(f"ev 2 {e.EV_KEY} {e.BTN_Y} 0")
drain(pads)

# Rumble from the game's side of virtual pad 1 reaches fake real pad 1 (and not 2).
rumble = ff.Rumble(strong_magnitude=0xC000, weak_magnitude=0x4000)
effect = ff.Effect(e.FF_RUMBLE, -1, 0, ff.Trigger(0, 0), ff.Replay(500, 0), ff.EffectType(ff_rumble_effect=rumble))
eid = pads[1].upload_effect(effect)
before = len(log_lines())
pads[1].write(e.EV_FF, eid, 1)
time.sleep(0.4)
new = [l for l in log_lines()[before:] if l.startswith("rumble")]
check("rumble from virtual pad 1 reaches fake pad 1", any(l.split()[:2] == ["rumble", "1"] and int(l.split()[2]) > 0 for l in new), str(new))
check("rumble does not reach fake pad 2", not any(l.split()[:2] == ["rumble", "2"] for l in new))
pads[1].write(e.EV_FF, eid, 0)
pads[1].erase_effect(eid)

# Latency: pad press to virtual pad event.
for d in pads.values():
    d.close()
cmd("burst 1 100")
for _ in range(100):
    time.sleep(0.1)
    lat = [l for l in log_lines() if l.startswith("latency")]
    if lat:
        break
parts = lat[-1].split() if lat else []
check("input-to-uinput latency measured", len(parts) == 4, " ".join(parts))
if len(parts) == 4:
    print(f"latency: median {parts[1]} us, max {parts[2]} us over {parts[3]} events")
    check("median latency under 5 ms", int(parts[1]) < 5000)
sys.exit(fails)
