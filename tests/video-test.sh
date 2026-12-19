#!/usr/bin/env bash
# Video discs (docs/video-format.md): a session in headless cage with the shell and the
# zircon-video player, driven by one virtual Xbox pad (uinput) that both see, as a controller is:
# insert, the disc's top menu, Play All, the disc's pop-up, the console's Back + Start menu (which
# must not open the disc's menus), quit, and resume on the next insert.
#
# Needs libmpv, python-evdev and write access to /dev/uinput. ~40 s.
#   tests/video-test.sh [shots-dir]
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release -p zircon-ui -p zircon-video || exit 2
export SDL_AUDIO_DRIVER=dummy
DISC=target/test-discs/synthetic
[ -f $DISC/NDISC/STREAM/ep01.mkv ] || tests/make-video-test-disc.sh 20 >/dev/null || exit 2
python3 -I -c 'import evdev' 2>/dev/null || { echo "python-evdev is missing"; exit 2; }
[ -w /dev/uinput ] || { echo "/dev/uinput isn't writable"; exit 2; }

W=$(mktemp -d)
SHOTS=$(realpath -m "${1:-$W/shots}")
mkdir -p "$SHOTS" "$W/media" "$W/data"
LOG=$W/shell.log
fails=0
DISC_ID=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' $DISC/NDISC/disc.json)

mkfifo "$W/pad"
python3 -I tests/uinput-pad.py "$W/pad" &
PAD=$!
trap 'kill $PAD 2>/dev/null' EXIT
sleep 1

check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
seen() { grep -qE "$1" "$LOG"; }
count() { grep -cE "$1" "$LOG"; }
# Colour at a point: the disc's menu background is a blue-pink gradient, the shell dark blue,
# the test video colour bars.
pixel() { python3 -I -c "from PIL import Image; im=Image.open('$SHOTS/$1').convert('RGB'); print(*im.getpixel(($2, $3)))" 2>/dev/null || echo 0 0 0; }
bright() { local p; p=($(pixel "$@")); echo $((p[0] + p[1] + p[2])); }

M=$W/media
pad() { echo "run echo '$*' > $W/pad"; }
# The dock is driven by the UI's own test pad: on the console the input service holds the
# game's pads while the dock is open, and this test has no input service, so the virtual pad
# (which the player reads too) only opens it.
SCRIPT="
wait 4.5
run cp -r $DISC $M/disc; wait 4
shot $SHOTS/01-top-menu.png
$(pad press a); wait 3
shot $SHOTS/02-playing.png
$(pad press start); wait 1.2
shot $SHOTS/03-popup.png
$(pad press b); wait 1
$(pad hold back+start 1.4); wait 1.2
shot $SHOTS/04-dock.png
press b; wait 1.5
shot $SHOTS/05-resumed.png
wait 2
$(pad hold back+start 1.4); wait 1.2
press up; press a; wait 3
shot $SHOTS/06-insert-after-quit.png
run rm -rf $M/disc; wait 1.5
run cp -r $DISC $M/disc; wait 4
shot $SHOTS/07-top-menu-again.png
$(pad press down); $(pad press a); wait 2.5
shot $SHOTS/08-resumed-title.png
run rm -rf $M/disc; wait 3
shot $SHOTS/09-insert-after-eject.png
exit"

echo "== video session in headless cage (screenshots in $SHOTS)"
timeout 120 tests/headless.sh env ENABLE_GAMESCOPE_WSI=0 \
    target/release/zircon-ui --media-dir "$M" --data-dir "$W/data" \
    --script "$SCRIPT" >"$LOG" 2>&1

STATE=$W/data/internal-card/saves/$DISC_ID/save/$DISC_ID.json
check "the video disc starts the video player" seen 'Player: .*/zircon-video'
check "it plays" seen '"kind":"Playing","title":"Synthetic Test Disc"'
check "the disc's own top menu has the screen" test "$(bright 01-top-menu.png 1100 300)" -gt 400
check "A on Play All plays the main title from the start" seen 'play all at 0.0 s'
check "the video has the screen" test "$(bright 02-playing.png 640 360)" -gt 150
check "Start opens the disc's pop-up" seen 'button Popup'
check "Back + Start opens the quick dock" seen 'dock open'
check "... and not the disc's pop-up or top menu" test "$(count 'button (Popup|TopMenu)')" -eq 1
check "B closes the dock" seen 'dock close'
check "the video has the screen again" test "$(bright 05-resumed.png 640 360)" -gt 150
check "quit: the resume point is kept on internal memory" test -f "$STATE"
check "... for Play All, past the start" python3 -I -c "import json,sys; s=json.load(open(sys.argv[1])); r=s['resume']; assert r['title']=='all' and r['position']>3, s" "$STATE"
check "back to the insert screen" seen '"kind":"SafeToRemove"'
check "reinserted: the top menu again" test "$(bright 07-top-menu-again.png 1100 300)" -gt 400
check "Resume continues where it stopped" grep -qE 'play all at ([3-9]|[1-9][0-9])\.[0-9] s' "$LOG"
check "taking the disc out during playback ends it: no paused menu" bash -c "! grep -qE '\"kind\":\"CartridgeRemoved\"' '$LOG'"
check "... straight back to the insert screen" test "$(count '"kind":"InsertScreen"')" -ge 3
check "... which is on screen" test "$(bright 09-insert-after-eject.png 200 360)" -lt 200
check "... with no 'Safe to remove' for a disc already out" test "$(count '"kind":"SafeToRemove"')" -eq 1
check "no player left running" bash -c '! pgrep -x zircon-video'

echo
if [ $fails = 0 ]; then echo "VIDEO TEST: PASS"; rm -rf "$W"; else echo "VIDEO TEST: $fails FAILED (log: $LOG)"; fi
[ $fails = 0 ]
