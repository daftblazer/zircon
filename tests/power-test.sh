#!/usr/bin/env bash
# Sleep and power-off (backend/console/src/power.rs): the text console gets what logind's
# PrepareForSleep / PrepareForShutdown give the shell, with folders standing in for drives.
# Before a sleep the game is paused and its saves are on the card; before a power-off the game is
# stopped and its saves are on the card; the console is ready well inside logind's delay.
#
#   tests/power-test.sh            ~30 s
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --bin zircon || exit 2
. tests/discs.sh
in_headless "$0" "$@"
kit_init
OD=$PWD/target/release/zircon
W=$(mktemp -d)
LOG=$W/play.log
fails=0

cleanup() { exec 3>&- 2>/dev/null; kill "${PLAY:-}" 2>/dev/null; [ $fails = 0 ] && rm -rf "$W"; }
trap cleanup EXIT
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
wait_for() {
    local re=$1 n=${2:-1} t=${3:-15} i
    for ((i = 0; i < t * 10; i++)); do
        [ "$(grep -cE "$re" "$LOG")" -ge "$n" ] && return 0
        sleep 0.1
    done
    echo "  (timed out waiting for \"$re\" #$n)"
    return 1
}
count() { grep -cE "$1" "$LOG"; }
say() { echo "$1" >&3; }
counter() { cat "$W/media/card/saves/$CART_ID/save/counter.txt" 2>/dev/null || echo 0; }

mkdir -p "$W/media" "$W/data"
protocol_disc "$W/cart" "Power Test Cartridge" || exit 2
"$MAKER" card "$W/card" --name "Card A" >/dev/null || exit 2
CART_ID=$(disc_id "$W/cart")

mkfifo "$W/in"
SDL_VIDEODRIVER=dummy XDG_CACHE_HOME=$W/cache "$OD" play --media-dir "$W/media" \
    --data-dir "$W/data" --quiet-game <"$W/in" >"$LOG" 2>&1 &
PLAY=$!
exec 3>"$W/in"
check "insert screen" wait_for "INSERT SCREEN"

echo "== sleep with nothing playing"
say sleep
check "ready at once" wait_for "ready for sleep"

echo "== sleep mid-game, before the first autosave"
cp -r "$W/card" "$W/media/card"
check "card detected" wait_for 'memory card "Card A"'
cp -r "$W/cart" "$W/media/cart"
check "game plays" wait_for "PLAYING: Power Test Cartridge"
sleep 4 # the test game autosaves every 10 s: nothing is on the card yet
check "nothing on the card yet" [ "$(counter)" = 0 ]
say sleep
check "console ready for sleep" wait_for "ready for sleep" 2
check "the game was paused" wait_for "PAUSED"
check "saves written to the card before sleeping" wait_for 'SAVED to memory card "Card A"'
C1=$(counter)
check "card holds the play so far (counter $C1 >= 3)" [ "$C1" -ge 3 ]
SLEEP_AT=$(grep -m1 -E "PAUSED" "$LOG" | sed -E 's/^\[ *([0-9.]+)s\].*/\1/')
READY_AT=$(grep -E "ready for sleep" "$LOG" | sed -n 2p | sed -E 's/^\[ *([0-9.]+)s\].*/\1/')
check "ready within 5 s (logind's default limit)" awk -v a="$SLEEP_AT" -v b="$READY_AT" 'BEGIN { exit !(b - a < 5) }'

echo "== wake: the game waits paused until the player resumes"
sleep 2
check "still paused after wake (counter unchanged)" [ "$(counter)" = "$C1" ]
say resume
check "resumes" wait_for "RESUMED|PLAYING" 1
sleep 3

echo "== power off mid-game"
SAFE=$(count "SAFE TO REMOVE")
INSERTS=$(count "INSERT SCREEN")
say poweroff
check "console ready for power-off" wait_for "ready for poweroff"
check "game stopped, back to the insert screen" wait_for "INSERT SCREEN" $((INSERTS + 1))
check "no \"safe to remove\" on the way out" [ "$(count "SAFE TO REMOVE")" = "$SAFE" ]
C2=$(counter)
check "card holds the later play (counter $C2 > $C1)" [ "$C2" -gt "$C1" ]
check "nothing left in staging unsynced" bash -c "! grep -rqs 'dirty = true' '$W/data/staging'"
check "no game left running" bash -c '! pgrep -x test-game >/dev/null'

say exit
wait "$PLAY" 2>/dev/null
echo
if [ $fails = 0 ]; then echo "power test: all passed"; else echo "power test: $fails failed (log: $LOG)"; fi
[ $fails = 0 ]
