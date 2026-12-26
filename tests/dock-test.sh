#!/usr/bin/env bash
# The quick dock (docs/zircon.md, "The quick dock") over a running game, in headless gamescope:
# vkcube plays through the console's launch path, a fake pad taps the dock button (Back + RB: a
# fake pad never presses Guide), the shell's test pad moves around the dock, and the checks read
# what reached gamescope:
#   - the frame rate limit: the game's own presented-frame rate (tests/media/dock/dock-game) with
#     the limit off and at 30, which must come out within 10 % of 30;
#   - the scaling filter and sharpness: the X11 properties on gamescope's root window;
#   - the performance overlay: the UI's own (no MangoHud): the level steps are checked by the UI's
#     log lines, and that nothing asks for a blur; that the overlay's pixels are on screen is NOT RUN: see the end
#     of this script for why;
#   - settings stick: quit, start the same game again (properties set again), another game (the
#     defaults).
#
#   tests/dock-test.sh
#   KEEP=1   keep the run's folder (logs); DOCK_TEST_DIR=<folder> for the run's folder
#
# Needs python-evdev, write access to /dev/uinput, vkcube, xprop, gamescope. Muted.
# Last line: `DOCK TEST: PASS` (for what ran; the not-run lines are listed) or `DOCK TEST: N FAILED`.
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release -p zircon-ui -p zircon-input || exit 2
. tests/discs.sh
for tool in vkcube xprop gamescope; do
    command -v "$tool" >/dev/null || { echo "$tool is not installed"; exit 2; }
done
[ -w /dev/uinput ] || { echo "no write access to /dev/uinput"; exit 2; }

# What gamescope needs is decided before it starts (the first run of this script), then the same
# script runs inside it.
if [ -z "${ZIRCON_IN_HEADLESS:-}" ]; then
    mkdir -p "${DOCK_TEST_DIR:-$PWD/target}"
    DOCK_W=$(mktemp -d "${DOCK_TEST_DIR:-$PWD/target}/dock-test.XXXXXX")
    export DOCK_W
    # -e: Steam integration, as the session runs it (gamescope acts on the dock's properties only
    # then).
    export HEADLESS_GAMESCOPE_ARGS="-e" gamescope_backend_virtual_connector_strategy=SingleApplication
fi
in_headless "$0" "$@"
export SDL_AUDIO_DRIVER=dummy
kit_init

W=$DOCK_W
mkdir -p "$W/media" "$W/src" "$W/data"
touch "$W/data/first-boot-done"
for g in a b; do
    src=$(mktemp -d "$W/game.XXXXXX")
    cp tests/media/dock/dock-game "$src/"
    "$MAKER" new-game "$W/src/cart-$g" --title "Dock Test $g" \
        --launch "platform=linux-x86_64,exec=dock-game" --from "$src" >/dev/null || exit 2
    rm -rf "$src"
done
ID_A=$(disc_id "$W/src/cart-a")

fails=0
notrun=()
PIDS=()
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
cleanup() {
    for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
    pkill -x dock-game 2>/dev/null
    wait 2>/dev/null
    rm -f "$SOCK"
    [ $fails = 0 ] && [ -z "${KEEP:-}" ] && rm -rf "${W:?}"
}
trap cleanup EXIT

# Only the fake pad is anyone's business; the service and the shell share one socket.
export SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT=0x045e/0x028e
export ZIRCON_INPUT_MODE_BUTTON=back+lb ZIRCON_INPUT_DOCK_BUTTON=back+rb
SOCK=$(mktemp -u /tmp/hl-dock.XXXXXX)
export ZIRCON_INPUT_SOCKET=$SOCK ZIRCON_INPUT_STATE=$W/state
export DOCK_GAME_LOG=$W/game.log
mkfifo "$W/fifo"
: >"$W/fake.log"
python3 tests/fake-pads.py "$W/fifo" "$W/fake.log" >"$W/fake.out" 2>&1 &
PIDS+=($!)
timeout 400 target/release/zircon-input >"$W/service.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 50); do grep -q "zircon-input: ready" "$W/service.log" && break; sleep 0.1; done
echo "plug 1 x360" >"$W/fifo"
for _ in $(seq 50); do grep -q "player 1 is" "$W/service.log" && break; sleep 0.1; done

# Step files for the shell's script (its `run` can't hold a ';').
# The dock button: a short press of Back + RB (BTN_SELECT 314, BTN_TR 311) on the fake pad.
printf "echo 'ev 1 1 314 1' >%s/fifo\necho 'ev 1 1 311 1' >%s/fifo\nsleep 0.15\necho 'ev 1 1 314 0' >%s/fifo\necho 'ev 1 1 311 0' >%s/fifo\n" "$W" "$W" "$W" "$W" >"$W/tap.sh"
# gamescope's properties as the game's display sees them, and the time.
cat >"$W/snap.sh" <<EOF
{ date +%s.%N; xprop -root GAMESCOPE_FPS_LIMIT GAMESCOPE_SCALING_FILTER GAMESCOPE_FSR_SHARPNESS GAMESCOPE_SHARPNESS GAMESCOPE_BLUR_MODE GAMESCOPE_FOCUSED_WINDOW; } >"$W/atoms-\$1.txt" 2>&1
echo "limiter file: \$(od -A n -t u4 \$GAMESCOPE_LIMITER_FILE 2>&1)" >>"$W/atoms-\$1.txt"
pgrep -fo dock-game >"$W/game-pid-\$1"
date +%s.%N >"$W/time-\$1.txt"
EOF

M=$W/media
cp -r "$W/src/cart-a" "$W/cart-a"
# Rows of the side panel: Display, Performance, Controllers, Mouse mode, Saves, Reset game, Quit game
# (Down/Up move, A acts, B closes; Up from the first row is Quit game).
# Display panel rows: frame rate limit (right: 30), scaling filter (right twice: FSR), sharpness.
SCRIPT="
wait 5
run cp -r $W/src/cart-a $M/cart-a; wait 14
run sh $W/snap.sh a-start
run sh $W/tap.sh; wait 1.5
press down; press a; wait 1.5
run sh $W/snap.sh a-perf1
press a; wait 1.5
run sh $W/snap.sh a-perf2
press up; press a; wait 0.5
press right; wait 0.4
press down; press right; press right; wait 0.4
press down; press right; press right; press right; wait 0.4
run sh $W/snap.sh a-display
press b; wait 0.4; press b; wait 0.6
run sh $W/snap.sh a-closed
wait 22
run sh $W/snap.sh a-limited
run sh $W/tap.sh; wait 1.2
press up; press a; wait 8
run sh $W/snap.sh a-quit
run rm -rf $M/cart-a; wait 2
run cp -r $W/src/cart-a $M/cart-a; wait 14
run sh $W/snap.sh a-again
wait 20
run sh $W/snap.sh a-again-later
run sh $W/tap.sh; wait 1.2
press up; press a; wait 8
run rm -rf $M/cart-a; wait 2
run cp -r $W/src/cart-b $M/cart-b; wait 14
run sh $W/snap.sh b-start
run sh $W/tap.sh; wait 1.2
press up; press a; wait 8
exit"
echo "== vkcube in headless gamescope (-e), the dock tapped open by a fake pad"
timeout 300 target/release/zircon-ui --media-dir "$M" --data-dir "$W/data" \
    --script "$SCRIPT" >"$W/shell.log" 2>&1

atom() { sed -n "s/^$2.*= *\([0-9]*\)\$/\1/p" "$W/atoms-$1.txt" | head -1; }
# The game's frame rate over rounds that began between two times (the log's lines: end mid start).
rate() { python3 -I - "$W/game.log" "$1" "$2" <<'EOF'
import sys, statistics
a, b = float(sys.argv[2]), float(sys.argv[3])
r = []
for line in open(sys.argv[1]):
    end, mid, start = map(float, line.split())
    if a <= start and end <= b and (end - mid) > (mid - start):
        r.append(120 / ((end - mid) - (mid - start)))
print(f"{statistics.median(r):.1f}" if r else "none")
EOF
}
tm() { cat "$W/time-$1.txt"; }

grep -E "dock|Playing|Quit|act " "$W/shell.log" | head -40
echo "-- results"
check "the dock opened from the fake pad's tap (a dock event reached the shell)" grep -q "dock open" "$W/shell.log"
check "a game starts with the defaults: no limit, linear filter" \
    [ "$(atom a-start GAMESCOPE_FPS_LIMIT)" = 0 ] && [ "$(atom a-start GAMESCOPE_SCALING_FILTER)" = 0 ]
check "Performance: the UI logged the level steps (FPS, then Normal)" \
    bash -c "grep -q 'dock: performance level 1' '$W/shell.log' && grep -q 'dock: performance level 2' '$W/shell.log'"
check "nothing asks for a blur (it costs every picture a redraw)" [ "$(atom a-start GAMESCOPE_BLUR_MODE)" != 1 ]
same() { [ -n "$(cat "$W/$1-$2")" ] && [ "$(cat "$W/$1-$2")" = "$(cat "$W/$1-$3")" ] && [ "$(cat "$W/$1-$2")" = "$(cat "$W/$1-$4")" ]; }
check "no restart: the same running game (its wrapper process) through the changes" same game-pid a-start a-perf2 a-display
check "in Steam mode (-e) gamescope still shows a window: the game is focused, with no Steam to pick it" [ "$(atom a-start GAMESCOPE_FOCUSED_WINDOW)" -gt 0 ]
check "Display: GAMESCOPE_FPS_LIMIT is 30" [ "$(atom a-display GAMESCOPE_FPS_LIMIT)" = 30 ]
check "Display: GAMESCOPE_SCALING_FILTER is 2 (FSR)" [ "$(atom a-display GAMESCOPE_SCALING_FILTER)" = 2 ]
check "Display: sharpness is 5 on both properties" [ "$(atom a-display GAMESCOPE_FSR_SHARPNESS)" = 5 ] && [ "$(atom a-display GAMESCOPE_SHARPNESS)" = 5 ]
check "settings are kept on the console, by game id" grep -q "\"$ID_A\"" "$W/data/dock.json"
off=$(rate 0 "$(tm a-perf2)")
lim=$(rate "$(tm a-closed)" "$(tm a-limited)")
echo "     presented frames per second, limit off: $off; limit 30: $lim"
check "the limit is off at first: the game runs at its normal rate" python3 -I -c "import sys; sys.exit(0 if '$off' != 'none' and float('$off') > 45 else 1)"
check "the 30 fps limit takes effect: within 10 % of 30" python3 -I -c "import sys; sys.exit(0 if '$lim' != 'none' and 27 <= float('$lim') <= 33 else 1)"
check "the same game started again gets its limit and filter back" \
    [ "$(atom a-again GAMESCOPE_FPS_LIMIT)" = 30 ] && [ "$(atom a-again GAMESCOPE_SCALING_FILTER)" = 2 ] && [ "$(atom a-again GAMESCOPE_SHARPNESS)" = 5 ]
lim2=$(rate "$(tm a-again)" "$(tm a-again-later)")
echo "     presented frames per second, started again: $lim2"
check "and the limit holds in the second run" python3 -I -c "import sys; sys.exit(0 if '$lim2' != 'none' and 27 <= float('$lim2') <= 33 else 1)"
check "another game has the defaults" \
    [ "$(atom b-start GAMESCOPE_FPS_LIMIT)" = 0 ] && [ "$(atom b-start GAMESCOPE_SCALING_FILTER)" = 0 ] && [ "$(atom b-start GAMESCOPE_SHARPNESS)" = 2 ]
check "quitting from the dock ends the game" bash -c '! pgrep -x dock-game >/dev/null'
check "the UI did not panic" bash -c "! grep -qE 'panicked at|thread .* panicked' '$W/shell.log'"

notrun+=("the overlay's pixels are on screen and match the level: gamescope's screenshots leave overlays out and under -e it delivers neither screenshots nor PipeWire frames; what is checked is the UI's log of the level change")
echo
for n in "${notrun[@]}"; do echo "NOT RUN: $n"; done
if [ $fails = 0 ]; then echo "DOCK TEST: PASS"; else echo "DOCK TEST: $fails FAILED (logs: $W)"; fi
exit $fails
