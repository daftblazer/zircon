#!/usr/bin/env python3
"""The control-socket checks of tests/input-test.sh: pad list, the Nintendo layout, per-game
remaps that follow the running game, deadzones, swapping players, passthrough and mouse mode,
against a running zircon-input with two fake pads (players 1 and 2, as input-check.py leaves
them) driven through tests/fake-pads.py's FIFO.
Prints `ok <name>` / `FAIL <name>`; the exit status is the number of failures.
Usage: input-layout-check.py <fifo> <fake-pads log>   (ZIRCON_INPUT_SOCKET names the socket)
"""
import json
import os
import select
import socket
import sys
import time

import evdev
from evdev import ecodes as e

FIFO, LOG = sys.argv[1], sys.argv[2]
SOCK = os.environ["ZIRCON_INPUT_SOCKET"]
VIRTUAL = (0x28DE, 0x11FF)
fails = 0


def check(name, ok, extra=""):
    global fails
    print(("ok   " if ok else "FAIL ") + name + (f"  ({extra})" if extra else ""), flush=True)
    fails += not ok


def cmd(line):
    with open(FIFO, "w") as f:
        f.write(line + "\n")


class Conn:
    """One connection to the service: requests, replies and pushed events."""

    def __init__(self):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(SOCK)
        self.buf = b""
        self.events = []

    def lines(self, timeout):
        end = time.time() + timeout
        while True:
            while b"\n" in self.buf:
                line, self.buf = self.buf.split(b"\n", 1)
                yield json.loads(line)
            left = end - time.time()
            if left <= 0 or not select.select([self.s], [], [], left)[0]:
                return
            data = self.s.recv(65536)
            if not data:
                return
            self.buf += data

    def ask(self, **req):
        self.s.sendall((json.dumps(req) + "\n").encode())
        for m in self.lines(2):
            if "ok" in m:
                return m
            self.events.append(m)
        return {"ok": False, "error": "no reply"}

    def pump(self, secs):
        for m in self.lines(secs):
            self.events.append(m)


def ask(**req):
    c = Conn()
    r = c.ask(**req)
    c.s.close()
    return r


def devices():
    out = []
    for path in evdev.list_devices():
        out.append(evdev.InputDevice(path))
    return out


def virtual_pads():
    pads = {}
    for d in devices():
        if (d.info.vendor, d.info.product) == VIRTUAL:
            pads[int(d.name.rsplit(" ", 1)[1])] = d
        else:
            d.close()
    return pads


def virtual_mouse():
    for d in devices():
        if d.name == "Zircon Virtual Mouse":
            return d
        d.close()
    return None


def events(dev, secs=0.4):
    out = []
    end = time.time() + secs
    while time.time() < end:
        if select.select([dev.fd], [], [], 0.05)[0]:
            out += [(ev.type, ev.code, ev.value) for ev in dev.read() if ev.type != e.EV_SYN]
    return out


def drain(*devs):
    for d in devs:
        events(d, 0.1)


def press(n, code, value=1):
    cmd(f"ev {n} {e.EV_KEY} {code} {value}")


def combo(down):
    """The mouse-mode buttons (the test runs the service with ZIRCON_INPUT_MODE_BUTTON=back+lb:
    a fake pad never presses Guide, which a running Steam client would act on)."""
    press(1, e.BTN_SELECT, down)
    press(1, e.BTN_TL, down)


def axis(n, code, value):
    cmd(f"ev {n} {e.EV_ABS} {code} {value}")


def wait_pads(count, kind=None, secs=5):
    end = time.time() + secs
    while time.time() < end:
        r = ask(cmd="pads")
        pads = r.get("pads", [])
        if len(pads) == count and (kind is None or any(p["kind"] == kind for p in pads)):
            return pads
        time.sleep(0.1)
    return ask(cmd="pads").get("pads", [])


pads = virtual_pads()
check("two virtual pads to start with", sorted(pads) == [1, 2], str(sorted(pads)))
if sorted(pads) != [1, 2]:
    sys.exit(1)
p1, p2 = pads[1], pads[2]

# ---- the pad list ----
listed = wait_pads(2)
check("the socket lists both pads by player",
      [p["slot"] for p in listed] == [0, 1] and all(p["kind"] == "xbox" for p in listed), str(listed))
check("a pad has a name and no mouse mode", all(p["name"] and not p["mouse"] for p in listed))
check("garbage is refused, not fatal", ask(cmd="nonsense").get("ok") is False and ask(cmd="pads")["ok"])

# ---- swapping players ----
check("players 1 and 2 swap", ask(cmd="swap_players", a=0, b=1)["ok"])
drain(p1, p2)
press(1, e.BTN_Y)
got = (events(p1), events(p2, 0.2))
check("after the swap fake pad 1 drives virtual pad 2", got == ([], [(e.EV_KEY, e.BTN_Y, 1)]), str(got))
press(1, e.BTN_Y, 0)
check("players swap back", ask(cmd="swap_players", a=0, b=1)["ok"])
drain(p1, p2)
press(1, e.BTN_Y)
got = events(p1)
check("and fake pad 1 drives virtual pad 1 again", got == [(e.EV_KEY, e.BTN_Y, 1)], str(got))
press(1, e.BTN_Y, 0)
drain(p1, p2)

# ---- a per-game remap, applied while the game runs ----
GAME = "test:remap"
layout = {"remap": {"a": "b", "b": "a", "x": None}, "passthrough": False}
check("a layout can be stored", ask(cmd="set_layout", game=GAME, layout=layout)["ok"])
check("and read back", ask(cmd="layout", game=GAME)["layout"]["remap"] == layout["remap"])
press(1, e.BTN_A)
got = events(p1)
check("no game running: no remap", got == [(e.EV_KEY, e.BTN_A, 1)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
game = Conn()
r = game.ask(cmd="game", id=GAME)
check("a game starts, no passthrough", r["ok"] and r["passthrough"] is False, str(r))
press(1, e.BTN_A)
got = events(p1)
check("its remap swaps A for B", got == [(e.EV_KEY, e.BTN_B, 1)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
press(1, e.BTN_X)
got = events(p1)
check("a button remapped to none does nothing", got == [], str(got))
press(1, e.BTN_X, 0)
drain(p1)
# The remap follows edits while the game runs.
layout["remap"] = {"a": "y"}
ask(cmd="set_layout", game=GAME, layout=layout)
press(1, e.BTN_A)
got = events(p1)
check("an edit applies to the running game", got == [(e.EV_KEY, e.BTN_Y, 1)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
# A held button changes role cleanly when the layout changes under it.
press(1, e.BTN_A)
drain(p1)
ask(cmd="reset_layout", game=GAME)
got = events(p1)
check("a held button moves with a layout change (Y up, A down)",
      sorted(got) == [(e.EV_KEY, e.BTN_A, 1), (e.EV_KEY, e.BTN_Y, 0)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
ask(cmd="set_layout", game=GAME, layout=layout)
press(1, e.BTN_A)
drain(p1)
game.s.close()  # the game ends with its connection
time.sleep(0.3)
got = events(p1, 0.3)
check("when the game ends the buttons go back (Y up, A down)",
      sorted(got) == [(e.EV_KEY, e.BTN_A, 1), (e.EV_KEY, e.BTN_Y, 0)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
check("the remap is gone", ask(cmd="reset_layout", game=GAME)["ok"])

# ---- deadzones ----
s = ask(cmd="settings")["settings"]
check("settings default to no deadzone and the Nintendo layout on",
      s["deadzone_left"] == 0 and s["nintendo_layout"] is True, str(s))
s["deadzone_left"] = 0.3
check("a deadzone can be set", ask(cmd="set_settings", settings=s)["ok"])
axis(1, e.ABS_X, 3000)
got = events(p1)
check("a small push inside the deadzone is nothing", got == [], str(got))
axis(1, e.ABS_X, 32767)
got = events(p1)
check("a full push still reaches the end", got and got[0][1] == e.ABS_X and got[0][2] >= 32700, str(got))
axis(1, e.ABS_X, 0)
drain(p1)
axis(1, e.ABS_RX, 3000)
got = events(p1)
check("the other stick has its own deadzone", got == [(e.EV_ABS, e.ABS_RX, 3000)], str(got))
axis(1, e.ABS_RX, 0)
drain(p1)
s["deadzone_left"] = 0.0
ask(cmd="set_settings", settings=s)

# ---- the Nintendo layout ----
cmd("unplug 2")
time.sleep(0.4)
cmd("plug 2 pro")
listed = wait_pads(2, "nintendo")
nintendo = [p for p in listed if p["kind"] == "nintendo"]
check("a Nintendo pad is recognised", len(nintendo) == 1, str(listed))
if nintendo:
    slot = nintendo[0]["slot"] + 1
    dev = pads[slot]
    drain(dev)
    press(slot, e.BTN_A)
    got = events(dev)
    press(slot, e.BTN_A, 0)
    drain(dev)
    press(slot, e.BTN_B)
    got2 = events(dev)
    press(slot, e.BTN_B, 0)
    drain(dev)
    check("its A comes out as B and its B as A",
          got == [(e.EV_KEY, e.BTN_B, 1)] and got2 == [(e.EV_KEY, e.BTN_A, 1)], str((got, got2)))
    s["nintendo_layout"] = False
    ask(cmd="set_settings", settings=s)
    press(slot, e.BTN_A)
    got = events(dev)
    check("with the layout off they pass straight through", got == [(e.EV_KEY, e.BTN_A, 1)], str(got))
    press(slot, e.BTN_A, 0)
    drain(dev)
    s["nintendo_layout"] = True
    ask(cmd="set_settings", settings=s)
press(1, e.BTN_A)
got = events(p1)
check("an Xbox pad is left alone", got == [(e.EV_KEY, e.BTN_A, 1)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
cmd("unplug 2")
time.sleep(0.4)
cmd("plug 2 x360w")
wait_pads(2)
time.sleep(0.3)

# ---- the live view of a pad ----
watcher = Conn()
watcher.ask(cmd="watch", slot=0)
axis(1, e.ABS_RX, 12345)
press(1, e.BTN_B)
watcher.pump(0.4)
states = [m for m in watcher.events if m.get("event") == "state"]
check("a watched pad's state arrives", bool(states) and "b" in states[-1]["buttons"] and states[-1]["rx"] == 12345,
      str(states[-1:] ))
press(1, e.BTN_B, 0)
axis(1, e.ABS_RX, 0)
watcher.s.close()
drain(p1)

# ---- mouse mode ----
sub = Conn()
r = sub.ask(cmd="subscribe")
check("a subscriber hears the pads and no mouse yet", r["ok"] and len(r["pads"]) == 2 and r["mouse"] is False)
check("no mouse device before it is needed", virtual_mouse() is None)
combo(1)
time.sleep(0.5)
sub.pump(0.1)
check("a short hold is not mouse mode", not any(m.get("event") == "mouse" for m in sub.events))
combo(0)
drain(p1)
sub.events.clear()
combo(1)
time.sleep(1.3)
sub.pump(0.2)
mouse_events = [m for m in sub.events if m.get("event") == "mouse"]
check("holding the buttons turns the pad into a mouse", mouse_events and mouse_events[-1]["on"] is True and mouse_events[-1]["slot"] == 0, str(mouse_events))
combo(0)
time.sleep(0.2)
mouse = virtual_mouse()
check("the virtual mouse exists", mouse is not None)
if mouse is None:
    sys.exit(1)
ptr = [m for m in sub.events if m.get("event") == "pointer"]
check("the pointer starts in the middle", bool(ptr) and abs(ptr[0]["x"] - 0.5) < 0.01 and abs(ptr[0]["y"] - 0.5) < 0.01, str(ptr[:1]))
pads_event = [m for m in sub.events if m.get("event") == "pads"]
check("subscribers see the pad as a mouse", pads_event and pads_event[-1]["pads"][0]["mouse"] is True)
drain(mouse, p1)
sub.events.clear()
axis(1, e.ABS_RX, 32767)
time.sleep(0.5)
axis(1, e.ABS_RX, 0)
got = events(mouse, 0.3)
xs = [v for t, c, v in got if t == e.EV_ABS and c == e.ABS_X]
check("the right stick moves the pointer sideways", len(xs) > 20 and xs == sorted(xs) and xs[-1] - xs[0] > 5000, f"{len(xs)} moves, {xs[:1]}..{xs[-1:]}")
sub.pump(0.1)
ptr = [m for m in sub.events if m.get("event") == "pointer"]
check("subscribers get the pointer too", len(ptr) > 20 and ptr[-1]["x"] > ptr[0]["x"])
# 0.5 s at full push is 0.55 screen widths at most.
check("full push is fast but bounded", 0.9 <= ptr[-1]["x"] <= 1.0 or 0.5 + 0.3 < ptr[-1]["x"] <= 1.0, str(ptr[-1:]))
axis(1, e.ABS_RY, 32767)
time.sleep(0.3)
axis(1, e.ABS_RY, 0)
got = events(mouse, 0.3)
ys = [v for t, c, v in got if t == e.EV_ABS and c == e.ABS_Y]
check("and down", len(ys) > 10 and ys[-1] > ys[0], f"{len(ys)} moves")
drain(mouse)
press(1, e.BTN_A)
got = events(mouse)
check("A clicks the left button", (e.EV_KEY, e.BTN_LEFT, 1) in got, str(got))
press(1, e.BTN_A, 0)
got = events(mouse)
check("and lets go", (e.EV_KEY, e.BTN_LEFT, 0) in got, str(got))
cmd(f"ev 1 {e.EV_ABS} {e.ABS_Z} 255")
got = events(mouse)
check("LT clicks the right button", (e.EV_KEY, e.BTN_RIGHT, 1) in got, str(got))
cmd(f"ev 1 {e.EV_ABS} {e.ABS_Z} 0")
drain(mouse)
axis(1, e.ABS_Y, 32767)
time.sleep(0.5)
axis(1, e.ABS_Y, 0)
got = events(mouse, 0.2)
wheel = sum(v for t, c, v in got if t == e.EV_REL and c == e.REL_WHEEL)
check("the left stick scrolls (down is negative wheel)", wheel < -2, str(wheel))
got = events(p1, 0.3)
check("meanwhile the virtual pad gets nothing (sticks, A, LT)", got == [], str(got))
# Pad 2 is still a pad.
drain(p2)
press(2, e.BTN_A)
got = events(p2)
check("the other player's pad is unaffected", got == [(e.EV_KEY, e.BTN_A, 1)], str(got))
press(2, e.BTN_A, 0)
drain(p2)
# Leave: hold Guide again.
sub.events.clear()
combo(1)
time.sleep(1.3)
sub.pump(0.2)
mouse_events = [m for m in sub.events if m.get("event") == "mouse"]
check("holding the buttons again leaves mouse mode", mouse_events and mouse_events[-1]["on"] is False, str(mouse_events))
combo(0)
time.sleep(0.2)
drain(p1, mouse)
press(1, e.BTN_A)
got = events(p1)
check("the virtual pad works again (and the buttons did not leak)", got == [(e.EV_KEY, e.BTN_A, 1)], str(got))
press(1, e.BTN_A, 0)
drain(p1)
got = events(mouse, 0.3)
check("the mouse is quiet again", not any(t == e.EV_KEY for t, c, v in got) and not any(t == e.EV_ABS for t, c, v in got), str(got))
check("the Mouse request does what Guide does", ask(cmd="mouse", slot=0, on=True)["ok"])
time.sleep(0.2)
check("and shows up in the pad list", ask(cmd="pads")["pads"][0]["mouse"] is True)
ask(cmd="mouse", slot=0, on=False)

# ---- the dock button (the test runs the service with ZIRCON_INPUT_DOCK_BUTTON=back+rb) ----
def dock_buttons(down):
    press(1, e.BTN_SELECT, down)
    press(1, e.BTN_TR, down)


drain(p1)
sub.events.clear()
dock_buttons(1)
time.sleep(0.15)
dock_buttons(0)
sub.pump(0.3)
taps = [m for m in sub.events if m.get("event") == "dock"]
check("a short press of the dock button is a tap, with the pad's slot", len(taps) == 1 and taps[0]["slot"] == 0, str(taps))
drain(p1)
sub.events.clear()
dock_buttons(1)
time.sleep(1.3)
dock_buttons(0)
sub.pump(0.3)
check("a long hold of it is not a tap", not any(m.get("event") == "dock" for m in sub.events), str(sub.events))
drain(p1)
check("the shell can say the dock is open", ask(cmd="dock", open=True)["ok"])
time.sleep(0.1)
press(1, e.BTN_A)
got = events(p1)
check("with the dock open the game's virtual pad sees nothing", got == [], str(got))
ask(cmd="dock", open=False)
got = events(p1)
check("closing it shows the held button again", (e.EV_KEY, e.BTN_A, 1) in got, str(got))
press(1, e.BTN_A, 0)
drain(p1)
sub.s.close()

# ---- passthrough: the game's pads are the real ones ----
GAME = "test:pass"
layout = {"remap": {}, "passthrough": True}
ask(cmd="set_layout", game=GAME, layout=layout)
for d in pads.values():
    d.close()
game = Conn()
r = game.ask(cmd="game", id=GAME)
check("a passthrough game is told so", r["ok"] and r["passthrough"] is True, str(r))
time.sleep(0.4)
check("its virtual pads are taken away", virtual_pads() == {})
ask(cmd="set_layout", game=GAME, layout={"remap": {}, "passthrough": False})
time.sleep(0.2)
check("a layout edit does not give them back mid-game", virtual_pads() == {})
game.s.close()
time.sleep(0.6)
back = virtual_pads()
check("when it ends the same two virtual pads are back", sorted(back) == [1, 2], str(sorted(back)))
ask(cmd="reset_layout", game=GAME)
for d in back.values():
    d.close()
sys.exit(fails)
