#!/usr/bin/env bash
# Stage 1 exit test: the CLI launches, pauses, saves and quits the protocol test game, and the
# protocol's failure rules hold. Runs inside a headless gamescope with the SDL dummy video driver
# unless VISIBLE=1.
#
#   tests/stage1-exit-test.sh
#
# The protocol game is built with the host's toolchain (see tests/test-kit.sh).
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --bin zircon || exit 2
. tests/discs.sh
in_headless "$0" "$@"
kit_init

[ "${VISIBLE:-0}" = 1 ] || export SDL_VIDEO_DRIVER=dummy
ND=target/release/zircon
GAME=$KIT/valid/protocol-game/game
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
SAVE=$WORK/save
fails=0

run_in() { local game=$1; shift; "$ND" game run "$game" test-game --protocol --save-dir "$SAVE" --run-dir "$WORK/run" --windowed --quiet-game "$@"; }
run() { run_in "$GAME" "$@"; }
check() { # name, condition...
    local name=$1; shift
    if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}
counter() { cat "$SAVE/counter.txt" 2>/dev/null || echo none; }

echo "== launch, pause, save, resume, reset, quit"
run --script 'wait 2.2; pause; expect paused 100ms; wait 1; flush; expect saved 1s; resume; expect resumed; wait 1; reset; expect ready; quit' >"$WORK/1.log"
check "scripted session passes" [ $? = 0 ]
check "pause acknowledged within 100 ms" grep -q '<- paused' "$WORK/1.log"
check "flush wrote counter.txt (2 s played before the flush)" [ "$(counter)" = 2 ]
check "no .tmp files left in the save dir" [ -z "$(find "$SAVE" -name '*.tmp')" ]

echo "== saves survive a paused flush, then a resume and quit"
run --script 'wait 1.2; pause; expect paused 100ms; wait 2; resume; expect resumed; wait 1.2; quit' >"$WORK/2.log"
check "session passes" [ $? = 0 ]
check "paused time isn't counted (2 + 2 = 4)" [ "$(counter)" = 4 ]

echo "== game-initiated autosave (every 10 s of play)"
rm -rf "$SAVE"
run --script 'expect saved 12s; quit' >"$WORK/3.log"
check "unsolicited saved arrived" [ $? = 0 ]
check "autosave wrote 10" [ "$(counter)" = 10 ]

echo "== power and dock: the game follows, and still knows after a reset"
"$ND" game run "$GAME" test-game --protocol --save-dir "$SAVE" --run-dir "$WORK/run" --windowed \
    --script 'device battery 1920x1080@120; wait 0.5; device fast docked 1280x720@60; wait 0.5; reset; expect ready; quit' >"$WORK/device.log" 2>&1
check "session passes" [ $? = 0 ]
check "starts as a console on mains power" grep -q 'device: full, mains, console, 0x0 at 0 Hz' "$WORK/device.log"
check "on battery it saves power" grep -q 'device: saver, battery, handheld, 1920x1080 at 120 Hz' "$WORK/device.log"
check "docked with a strong charger: full, also after the reset" [ "$(grep -c 'device: full, fast, handheld, docked, 1280x720 at 60 Hz' "$WORK/device.log")" = 2 ]

echo "== console crash: control socket closes, game saves and exits"
rm -rf "$SAVE"
run --script 'wait 1.5; close' >"$WORK/4.log"
check "game exited by itself" grep -q 'game process exited (exit status: 0)' "$WORK/4.log"
check "game saved before exiting" [ "$(counter)" = 1 ]

echo "== console SIGKILLed mid-game"
rm -rf "$SAVE"
"$ND" game run "$GAME" test-game --protocol --save-dir "$SAVE" --run-dir "$WORK/run" --windowed --quiet-game --script "wait 60" >"$WORK/5.log" &
cli=$!
for _ in $(seq 100); do grep -q '<- ready' "$WORK/5.log" && break; sleep 0.1; done
sleep 2.2 # 2 s of play after ready
game=$(pgrep -x test-game)
kill -9 "$cli"; wait "$cli" 2>/dev/null
sleep 1
check "game found" [ -n "$game" ]
check "game is gone" bash -c "! kill -0 $game 2>/dev/null"
check "game saved before exiting" [ "$(counter)" = 2 ]

echo "== game ignores quit: SIGTERM after 5 s"
TEST_GAME_IGNORE_QUIT=1 run --script 'wait 0.5; quit' >"$WORK/6.log"
check "run reports failure" [ $? != 0 ]
check "console escalated to a signal" grep -qE "sent SIG(TERM|KILL)" "$WORK/6.log"
check "no game process left running" bash -c '! pgrep -x test-game'

echo "== a missing program is refused before launch"
run_in "$WORK/nothing" --script quit >"$WORK/7.log" 2>&1
check "refused" [ $? = 2 ]
check "message names the problem" grep -q "test-game is missing" "$WORK/7.log"

echo "== nothing left behind in the run dir"
# The SIGKILLed console above left its config file; the next launch sweeps it.
run --script quit >/dev/null
check "no sockets or configs left" [ -z "$(ls "$WORK/run" 2>/dev/null)" ]

echo
if [ $fails = 0 ]; then echo "STAGE 1 EXIT TEST: PASS"; else echo "STAGE 1 EXIT TEST: $fails FAILED (logs in $WORK)"; trap - EXIT; fi
[ $fails = 0 ]
