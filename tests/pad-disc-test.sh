#!/usr/bin/env bash
# A real disc image played with a gamepad only, through the console's input service: a fake
# "real" Xbox pad (tests/fake-pads.py) goes into zircon-input, the game gets the virtual pad
# (docs/zircon.md, "Controllers"), and the pad presses A every few seconds while the game runs,
# which is how a player would get through first-start dialogs (Xalia), launchers and title menus.
# Everything else is tests/real-disc-test.sh (screenshots every 5 s; a person judges them).
#
#   tests/pad-disc-test.sh <disc image> <shots dir> [seconds to watch, default 180]
#   PRESS_AFTER=40 PRESS_EVERY=4   when the presses start (s after the start) and how often
#   PRESS_UNTIL=<s>                when they stop (default: 10 s before the first insert's quit,
#                                  so they never land in the shell's own menus)
#
# The fake pad never presses Guide: the desktop's own Steam client sees uinput pads too.
set -uo pipefail
cd "$(dirname "$0")/.."
IMG=${1:?disc image}
SHOTS=${2:?shots dir}
SECS=${3:-180}

cargo build -q --release -p zircon-input || exit 2
W=$(mktemp -d -p "${REAL_DISC_TEST_DIR:-$PWD/target}" pad.XXXXXX)
export ZIRCON_INPUT_SOCKET=$W/input.sock ZIRCON_INPUT_STATE=$W/state
cleanup() {
    [ -n "${PRESSER:-}" ] && kill "$PRESSER" 2>/dev/null
    [ -n "${PADS:-}" ] && { echo "unplug 1" >"$W/fifo"; sleep 0.5; kill "$PADS" 2>/dev/null; }
    [ -n "${SVC:-}" ] && kill "$SVC" 2>/dev/null
    wait 2>/dev/null
    [ -n "${KEEP:-}" ] && echo "kept: $W" || rm -rf "$W"
}
trap cleanup EXIT

target/release/zircon-input >"$W/service.log" 2>&1 &
SVC=$!
for _ in $(seq 50); do grep -q "zircon-input: ready" "$W/service.log" && break; sleep 0.2; done
grep -q "zircon-input: ready" "$W/service.log" || { echo "the input service did not start"; exit 2; }
mkfifo "$W/fifo"
python3 tests/fake-pads.py "$W/fifo" "$W/fake.log" >"$W/fake.out" 2>&1 &
PADS=$!
exec 9<>"$W/fifo"   # keep the FIFO open between commands
echo "plug 1 x360" >&9

# A on the fake pad (EV_KEY BTN_SOUTH), from PRESS_AFTER s on, every PRESS_EVERY s.
(
    sleep "${PRESS_AFTER:-40}"
    end=$((SECONDS + ${PRESS_UNTIL:-$((SECS + ${INSTALL_SECS:-0} - 10))} - ${PRESS_AFTER:-40}))
    while [ $SECONDS -lt $end ]; do
        echo "ev 1 1 304 1" >&9; sleep 0.15; echo "ev 1 1 304 0" >&9
        sleep "${PRESS_EVERY:-4}"
    done
) &
PRESSER=$!

tests/real-disc-test.sh "$IMG" "$SHOTS" "$SECS"
rc=$?
kill "$PRESSER" 2>/dev/null; PRESSER=
echo "input service log (it names each pad it takes; leases aren't logged):"
tail -8 "$W/service.log" | sed 's/^/  /'
exit $rc
