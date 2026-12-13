#!/usr/bin/env bash
# Mouse mode's overlay over a running game (docs/zircon.md, "Controllers"): a game plays in
# headless gamescope, a fake pad (tests/fake-pads.py through zircon-input) holds Guide for a
# second, and the shell's overlay window must show the "Mouse mode" label and a cursor over the
# game's frame, which must stay visible. The right stick moves the cursor; holding Guide again
# takes the overlay away. Screenshots are the shell's own `shot` (gamescopectl screenshot).
#
#   tests/overlay-test.sh [shots-dir]
#   COMPOSITOR=cage ... best effort fallback (a plain window instead of a gamescope overlay)
#
# Needs python-evdev, write access to /dev/uinput, PIL.
# Last line: `OVERLAY TEST: PASS` or `OVERLAY TEST: N FAILED`.
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release -p zircon-ui -p zircon-input || exit 2
. tests/discs.sh
export COMPOSITOR=${COMPOSITOR:-gamescope}
in_headless "$0" "$@"
export SDL_AUDIO_DRIVER=dummy
kit_init
[ -w /dev/uinput ] || { echo "no write access to /dev/uinput"; exit 2; }

W=$(mktemp -d "${TMPDIR:-/tmp}/overlay-test.XXXXXX")
SHOTS=$(realpath -m "${1:-$W/shots}")
mkdir -p "$SHOTS" "$W/media" "$W/src" "$W/data"
touch "$W/data/first-boot-done"
protocol_disc "$W/src/cart" "Overlay Test Cartridge" || exit 2
"$MAKER" card "$W/src/card-a" --name "Card A" >/dev/null || exit 2

fails=0
PIDS=()
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
cleanup() {
    for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
    wait 2>/dev/null
    [ $fails = 0 ] && [ -z "${KEEP:-}" ] && rm -rf "${W:?}"
}
trap cleanup EXIT

# Only the fake pad is anyone's business; the service and the shell share one socket.
export SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT=0x045e/0x028e
export ZIRCON_INPUT_MODE_BUTTON=back+lb ZIRCON_INPUT_DOCK_BUTTON=back+rb
export ZIRCON_INPUT_SOCKET=$W/input.sock ZIRCON_INPUT_STATE=$W/state
mkfifo "$W/fifo"
: >"$W/fake.log"
python3 tests/fake-pads.py "$W/fifo" "$W/fake.log" >"$W/fake.out" 2>&1 &
PIDS+=($!)
timeout 200 target/release/zircon-input >"$W/service.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 50); do grep -q "zircon-input: ready" "$W/service.log" && break; sleep 0.1; done
echo "plug 1 x360" >"$W/fifo"
for _ in $(seq 50); do grep -q "player 1 is" "$W/service.log" && break; sleep 0.1; done
# Back + LB held 1.4 s, then let go (pad 1): mouse mode on or off (never Guide: see input-test.sh).
# (As files: a script's `run` step can't hold a ';'.)
printf "echo 'ev 1 1 314 1' >%s/fifo\necho 'ev 1 1 310 1' >%s/fifo\nsleep 1.4\necho 'ev 1 1 314 0' >%s/fifo\necho 'ev 1 1 310 0' >%s/fifo\n" "$W" "$W" "$W" "$W" >"$W/guide.sh"
# 0.2 s at full speed (1.1 screens/s) moves the pointer ~280 px from the centre, well short of the
# right edge, where the arrow would be drawn off screen (it used to be 0.45 s: ~7 px from it).
printf "echo 'ev 1 3 3 32767' >%s/fifo\nsleep 0.2\necho 'ev 1 3 3 0' >%s/fifo\n" "$W" "$W" >"$W/push.sh"


M=$W/media
# One pass: a fresh shell and game, mouse mode on and off, pictures in $SHOTS/$1.
pass() { # <mode: external|window>
    local mode=$1 dir=$SHOTS/$1
    mkdir -p "$dir"
    rm -rf "$M" "$W/data/installs" "$W/data/internal-card"; mkdir -p "$M"
    local script="
wait 5; run cp -r $W/src/card-a $M/card-a; wait 0.6
run cp -r $W/src/cart $M/cart; wait 5
shot $dir/1-playing.png
run sh $W/guide.sh; wait 1
shot $dir/2-mouse.png
wait 2; shot $dir/2b-mouse-later.png
run sh $W/push.sh; wait 1
shot $dir/3-moved.png
run sh $W/guide.sh; wait 1
shot $dir/4-after.png
exit"
    echo "== a game, mouse mode on and off, overlay mode $mode (headless ${COMPOSITOR:-gamescope}; pictures in $dir)"
    ZIRCON_OVERLAY_MODE=$mode timeout 150 target/release/zircon-ui --media-dir "$M" --data-dir "$W/data" \
        --script "$script" >"$W/shell-$mode.log" 2>&1
    python3 -I - "$dir" <<'EOF' >"$W/pixels-$mode.txt"
import sys
from PIL import Image
d = sys.argv[1]
def bright(im):
    return sum(im.getpixel((im.width // 2, im.height // 2)))
def accent(im):
    # the label's rim and dot: the default accent (red, #ff4d57), in the top strip
    n = 0
    for y in range(0, im.height // 8):
        for x in range(im.width // 4, 3 * im.width // 4):
            r, g, b = im.getpixel((x, y))
            n += (abs(r - 0xff) < 24 and abs(g - 0x4d) < 24 and abs(b - 0x57) < 24)
    return n
def whites(im):
    # the cursor: near-white pixels below the game's title; their mean x
    xs = [x for y in range(im.height // 5, im.height) for x in range(im.width)
          if min(im.getpixel((x, y))) > 245]
    return (sum(xs) / len(xs) if xs else -1, len(xs))
for n in ("1-playing", "2-mouse", "2b-mouse-later", "3-moved", "4-after"):
    try:
        im = Image.open(f"{d}/{n}.png").convert("RGB")
    except Exception:
        print(n, "missing")
        continue
    print(n, "bright", bright(im), "accent", accent(im), "white", whites(im))
EOF
    cat "$W/pixels-$mode.txt"
}
px() { sed -n "s/^$2 .*$3 \([0-9.-]*\).*/\1/p" "$W/pixels-$1.txt" | head -1; }

pass external
check "gamescope took the window as an overlay" grep -q "overlay: external, marked: true" "$W/shell-external.log"
check "the game has the screen before mouse mode" [ "$(px external 1-playing bright)" -gt 250 ]
check "mouse mode as an overlay leaves the game on screen and focused" [ "$(px external 2-mouse bright)" -gt 250 ]
check "(still, a second later, and with the pointer moved)" [ "$(px external 3-moved bright)" -gt 250 ]
check "and after leaving it" [ "$(px external 4-after bright)" -gt 250 ]
# gamescopectl screenshot leaves external overlays out (a gamescope property): the
# label can't be seen in it, so the window pass below checks how the overlay looks.

pass window
check "the overlay window shows the label" [ "$(px window 2-mouse accent)" -gt 400 ]
check "and a cursor" grep -qE "^2-mouse .*white \([0-9.]+, [1-9][0-9]*\)" "$W/pixels-window.txt"
check "no label before mouse mode" [ "$(px window 1-playing accent)" -lt 50 ]
check "the right stick moved the cursor right" python3 -I -c "
import re,sys
t=open('$W/pixels-window.txt').read()
a=re.search(r'2-mouse .*white \(([0-9.-]+)',t); b=re.search(r'3-moved .*white \(([0-9.-]+)',t)
sys.exit(0 if a and b and float(b.group(1)) > float(a.group(1)) + 100 else 1)"
check "leaving mouse mode takes the overlay away" [ "$(px window 4-after accent)" -lt 50 ]
check "and the game is on screen again" [ "$(px window 4-after bright)" -gt 250 ]

if [ $fails = 0 ]; then echo "OVERLAY TEST: PASS"; else echo "OVERLAY TEST: $fails FAILED"; fi
exit $fails
