#!/usr/bin/env bash
# The input service (docs/zircon.md, "Controllers"): zircon-input owns every physical pad and
# gives games virtual Xbox 360 pads; games must see those and no real pad.
#
#   tests/input-test.sh
#   KEEP=1   keep the run's folder (logs) for a look afterwards
#
# Two fake "real" pads (an Xbox 360 pad and an Xbox 360 wireless receiver, on /dev/uinput, as
# tests/fake-pads.py makes them) stand in for the hardware. Checks the virtual pads (buttons,
# sticks, triggers, D-pad, slots across replug, rumble back to the real pad, latency), then a
# native Linux probe and a Windows probe (Zircon's Wine) started through the console's launch path, and
# the shell's own view (it ignores the virtual pads).
#
# Needs python-evdev, write access to /dev/uinput, ZIRCON_WINE and ZIRCON_WINE_PREFIX (a Wine
# tree and a template prefix made with it), clang + lld (the .exe), a C compiler and SDL3 (the
# native probe) and headless gamescope. Muted: SDL_AUDIO_DRIVER=dummy.
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release -p zircon-cli -p zircon-input || exit 2
make -s -C tests/media/pad-probe >/dev/null || exit 2
. tests/discs.sh
in_headless "$0" "$@"
export SDL_AUDIO_DRIVER=dummy

OD=$PWD/target/release/zircon
SVC=$PWD/target/release/zircon-input
PROBES=$PWD/tests/media/pad-probe/bin
for var in ZIRCON_WINE ZIRCON_WINE_PREFIX; do
    [ -n "${!var:-}" ] || { echo "set $var (a Wine tree / a template prefix made with it; docs/zircon.md)"; exit 2; }
done
[ -w /dev/uinput ] || { echo "no write access to /dev/uinput"; exit 2; }
mkdir -p target
W=$(mktemp -d "$PWD/target/input-test.XXXXXX")
fails=0
PIDS=()
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
cleanup() {
    for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
    wait 2>/dev/null
    rm -f "$SOCK"
    [ $fails = 0 ] && [ -z "${KEEP:-}" ] && rm -rf "${W:?}"
}
trap cleanup EXIT
fifo() { echo "$*" >"$W/fifo"; }
count_in() { # <file> <regex>
    grep -cE "$2" "$1"
}
wait_for() { # <file> <regex> [timeout s]
    local i
    for ((i = 0; i < ${3:-20} * 10; i++)); do
        [ "$(count_in "$1" "$2")" -ge 1 ] && return 0
        sleep 0.1
    done
    echo "  (timed out waiting for \"$2\" in ${1##*/})"
    return 1
}

# This machine's own pads (if any) are none of the test's business: the service reads only the
# fake ones (SDL's own variable, as the shell and games use it).
export SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT=0x045e/0x028e,0x045e/0x02a1,0x057e/0x2009
# The service's socket and layouts file, in the run's folder (games and tools find the socket here).
# Mouse mode on Back + LB: a fake pad must never press Guide (a Steam client on the desktop opens).
export ZIRCON_INPUT_MODE_BUTTON=back+lb
# The dock button the same way (a short press of Back + RB; a real console's is the Guide tap).
export ZIRCON_INPUT_DOCK_BUTTON=back+rb
# (A short path: unix socket paths are limited to 108 bytes.)
SOCK=$(mktemp -u /tmp/hl-input.XXXXXX)
export ZIRCON_INPUT_SOCKET=$SOCK ZIRCON_INPUT_STATE=$W/state

echo "== fake pads and the service"
mkfifo "$W/fifo"
: >"$W/fake.log"
python3 tests/fake-pads.py "$W/fifo" "$W/fake.log" >"$W/fake.out" 2>&1 &
PIDS+=($!)
timeout 300 "$SVC" >"$W/service.log" 2>&1 &
PIDS+=($!)
check "the service starts" wait_for "$W/service.log" "zircon-input: ready" 10
fifo plug 1 x360
fifo plug 2 x360w
check "both pads become players" wait_for "$W/service.log" "player 2 is" 10
sleep 0.5

echo "== virtual pads (evdev)"
timeout 120 python3 tests/input-check.py "$W/fifo" "$W/fake.log" | tee "$W/evdev.log"
n=$(grep -c '^FAIL' "$W/evdev.log")
fails=$((fails + n))
[ "$(grep -c '^ok' "$W/evdev.log")" -ge 15 ] || { echo "FAIL the evdev checks didn't run"; fails=$((fails + 1)); }

echo "== the control socket: layouts, remaps, deadzones, mouse mode, passthrough"
timeout 180 python3 tests/input-layout-check.py "$W/fifo" "$W/fake.log" | tee "$W/layout.log"
fails=$((fails + $(grep -c '^FAIL' "$W/layout.log")))
[ "$(grep -c '^ok' "$W/layout.log")" -ge 45 ] || { echo "FAIL the socket checks didn't run"; fails=$((fails + 1)); }

echo "== a native Linux game, through the launch path"
mkdir -p "$W/save-linux" "$W/cache-linux" "$W/run"
timeout 120 "$OD" game run "$PROBES" pad-probe --save-dir "$W/save-linux" --cache-dir "$W/cache-linux" \
    --run-dir "$W/run" --script "expect exit 60s" >"$W/linux.log" 2>&1
grep 'pad-probe' "$W/linux.log"
check "the game sees exactly two gamepads" [ "$(count_in "$W/linux.log" 'pad-probe: SDL sees 2 gamepads')" = 1 ]
check "both are virtual pads" [ "$(count_in "$W/linux.log" 'pad-probe: gamepad 28de:11ff ')" = 2 ]
check "no real pad reaches the game" [ "$(count_in "$W/linux.log" 'pad-probe: gamepad 045e')" = 0 ]

echo "== a passthrough game (layout says so): the real pads, no virtual one, no hiding environment"
python3 tests/input-ctl.py '{"cmd":"set_layout","game":"test:pass","layout":{"passthrough":true}}' >"$W/ctl.log"
check "the layout is stored" grep -q '"ok":true' "$W/ctl.log"
timeout 120 "$OD" game run "$PROBES" pad-probe --game-id test:pass --save-dir "$W/save-linux" --cache-dir "$W/cache-linux" \
    --run-dir "$W/run" --script "expect exit 60s" >"$W/pass.log" 2>&1
grep 'pad-probe' "$W/pass.log"
check "the game sees exactly two gamepads" [ "$(count_in "$W/pass.log" 'pad-probe: SDL sees 2 gamepads')" = 1 ]
check "both are the real pads" [ "$(count_in "$W/pass.log" 'pad-probe: gamepad 045e')" = 2 ]
check "no virtual pad reaches it" [ "$(count_in "$W/pass.log" 'pad-probe: gamepad 28de')" = 0 ]
sleep 0.5
check "the virtual pads are back when it ends" [ "$(python3 -c "import evdev; print(sum((d.info.vendor, d.info.product) == (0x28de, 0x11ff) for d in map(evdev.InputDevice, evdev.list_devices())))")" = 2 ]
python3 tests/input-ctl.py '{"cmd":"reset_layout","game":"test:pass"}' >/dev/null

echo "== the shell's view (it ignores the virtual pads)"
SDL_GAMECONTROLLER_IGNORE_DEVICES=$("$SVC" --print-ignore) timeout 30 "$PROBES/pad-probe" >"$W/shell.log" 2>&1
grep 'pad-probe' "$W/shell.log"
check "the shell sees the two real pads" [ "$(count_in "$W/shell.log" 'pad-probe: gamepad 045e:(028e|02a1)')" = 2 ]
check "the shell sees no virtual pad" [ "$(count_in "$W/shell.log" 'pad-probe: gamepad 28de')" = 0 ]

echo "== a Windows game (Zircon's Wine), through the launch path"
mkdir -p "$W/save-win" "$W/cache-win"
timeout 400 "$OD" game run "$PROBES" pad-probe.exe --windows --save-dir "$W/save-win" --cache-dir "$W/cache-win" \
    --run-dir "$W/run" --script "expect exit 240s" >"$W/win.log" 2>&1
# Wine doesn't hand on a console program's stdout: the probe writes a file in the save's Windows folder.
cat "$W"/save-win/windows/AppData/Roaming/pad-probe.txt >"$W/win-probe.log" 2>/dev/null
cat "$W/win-probe.log"
check "XInput sees exactly two pads" [ "$(count_in "$W/win-probe.log" 'pad-probe: xinput pads 2')" = 1 ]
check "DirectInput lists two controllers" [ "$(count_in "$W/win-probe.log" 'pad-probe: directinput devices 2')" = 1 ]
check "DirectInput lists only the virtual pads" [ "$(count_in "$W/win-probe.log" 'pad-probe: directinput 28de:11ff ')" = 2 ]

if [ $fails = 0 ]; then echo "INPUT TEST: PASS"; else echo "INPUT TEST: $fails FAILED"; fi
exit $fails
