#!/usr/bin/env bash
# Stage 3 session test: a whole session in cage (headless) driven only by a gamepad (the
# shell's virtual test pad, through the real SDL path): boot, insert, the game asks for a card, play, the
# Back + Start dock, save manager, resume, quit, settings and save copying. Checks the console's
# states in the shell's log and what the screen actually shows (game vs shell) in screenshots.
#
# The real exit test is the same session on SteamOS in Game Mode with a controller; this is
# its stand-in on the dev box.
#
#   tests/stage3-session-test.sh [shots-dir]
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release -p zircon-ui -p zircon-repo || exit 2
. tests/discs.sh
export SDL_AUDIO_DRIVER=dummy
kit_init

W=$(mktemp -d)
SHOTS=$(realpath -m "${1:-$W/shots}")
mkdir -p "$SHOTS" "$W/media" "$W/src" "$W/data"
touch "$W/data/first-boot-done"   # past the first-boot screens
LOG=$W/shell.log
fails=0

protocol_disc "$W/src/cart" "Zircon Test Cartridge" || exit 2
"$MAKER" card "$W/src/card-a" --name "Card A" >/dev/null || exit 2
"$MAKER" card "$W/src/card-b" --name "Card B" >/dev/null || exit 2
# An update drive with a theme, signed by a key the console doesn't know yet.
REPO=target/release/zircon-repo
"$REPO" keygen --name "Test Updates" --out "$W/keys" >/dev/null || exit 2
cp -r tests/media/update-theme "$W/night" && sed -i 's/^version = .*/version = "1.0.0"/' "$W/night/theme.toml"
"$REPO" pack "$W/night" --key "$W/keys/test-updates.key" -o "$W/src/drive/updates" >/dev/null || exit 2

check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
seen() { grep -qE "$1" "$LOG"; }
count() { grep -cE "$1" "$LOG"; }
# Brightness at the screen centre: the test game's screen is bright, the shell is dark blue.
bright() { python3 -I -c "from PIL import Image; im=Image.open('$1').convert('RGB'); print(sum(im.getpixel((im.width//2, im.height//2))))" 2>/dev/null || echo 0; }
game_on_screen() { [ "$(bright "$SHOTS/$1")" -gt 250 ]; }
# The shell is dark overall; its centre may be a gold focused button, so it's judged on the average.
mean() { python3 -I -c "from PIL import Image; print(sum(Image.open('$1').convert('RGB').resize((1, 1), Image.BOX).getpixel((0, 0))))" 2>/dev/null || echo 999; }
shell_on_screen() { [ "$(mean "$SHOTS/$1")" -lt 200 ]; }

M=$W/media
SCRIPT="
wait 4.5; shot $SHOTS/01-insert.png
run cp -r $W/src/card-a $M/card-a; wait 0.6
run cp -r $W/src/card-b $M/card-b; wait 0.6
run cp -r $W/src/cart $M/cart; wait 4
shot $SHOTS/02-card-question.png
run echo 2 >$W/pick; wait 2.5
shot $SHOTS/03-playing.png
hold back+start 1.3; wait 1
shot $SHOTS/04-dock.png
press down; press down; press down; press down; press a; wait 1.2
shot $SHOTS/05-saves-in-game.png
press b; wait 1.5
shot $SHOTS/07-resumed.png
hold back+start 1.3; wait 1
press up; press a; wait 4
shot $SHOTS/08-insert-after-quit.png
run rm -rf $M/cart; wait 1
press start; wait 0.6; press a; wait 1
shot $SHOTS/09-settings.png
press down; press down; press down; press down; press a; wait 0.8
press down; press down; press down; press down; press a; wait 1.2
press right; press a; wait 0.5; press a; wait 0.5; press a; wait 1.2
shot $SHOTS/10-copied.png
press b; wait 0.8
shot $SHOTS/11-back-to-settings.png
press b; wait 0.8; press b; wait 0.8
shot $SHOTS/12-insert.png
run cp -r $W/src/drive $M/drive; wait 2
shot $SHOTS/13-trust.png
press a; wait 1
shot $SHOTS/14-install.png
press down; press a; wait 1.5
shot $SHOTS/15-insert-after-no.png
press start; wait 0.6; press a; wait 1; press down; press down; press down; press down; press down; press a; wait 0.8; press right; wait 0.8
shot $SHOTS/16-settings-updates.png
press left; press b; wait 0.6; press b; wait 0.8
exit"

# The shell lives over the game the way it does on the console: in gamescope (cage stacks the game on top).
export TEST_GAME_PICKS=$W/pick
export COMPOSITOR=${COMPOSITOR:-gamescope}
echo "== session in headless $COMPOSITOR (screenshots in $SHOTS)"
timeout 180 tests/headless.sh \
    target/release/zircon-ui --media-dir "$M" --data-dir "$W/data" \
    --script "$SCRIPT" >"$LOG" 2>&1
CART_ID=$(disc_id "$W/src/cart")

check "boots to the insert screen" seen '"kind":"InsertScreen"'
check "the UI tells the backend it is up (a new system proves itself)" seen 'act ui-ready'
check "insert screen on screen" shell_on_screen 01-insert.png
check "two cards: the game asks which one itself" seen 'CHOOSE CARD to load: 1\) Card A  2\) Card B  3\) Internal memory'
check "the question is on screen (the loading screen stepped aside)" game_on_screen 02-card-question.png
check "saves go to Card B" seen 'Saves go to memory card \\"Card B\\"'
check "the game has the screen while playing" game_on_screen 03-playing.png
check "Back + Start held 1 s opens the quick dock" seen 'pad combo'
check "the dock is up (and the game is not paused by it)" bash -c "grep -q 'dock open' '$LOG' && ! sed -n '/dock open/,/act menu/p' '$LOG' | grep -q '\"kind\":\"Paused\"'"
check "Save manager from the dock pauses the game and opens the save manager" seen 'act menu'
check "game paused" seen '"kind":"Paused"'
check "save manager from the dock" seen 'act saves'
check "Back from the save manager resumes the game (no pause menu)" seen '"kind":"Resumed"'
check "the game has the screen again after resume" game_on_screen 07-resumed.png
check "quit: saved to Card B" seen '"kind":"Saved","to":"memory card \\"Card B\\""'
check "safe to remove" seen '"kind":"SafeToRemove"'
check "insert screen after quit" shell_on_screen 08-insert-after-quit.png
check "settings opened" seen 'act settings'
check "save copied from Card B to Card A" seen '"kind":"Info","message":"Copied"'
check "Card A now holds the save" test -d "$M/card-a/saves/$CART_ID/save"
check "an update drive asks to trust its key" seen '"kind":"UpdateAsk","question":"Trust updates from \\"Test Updates\\"\?'
check "trust question on screen" shell_on_screen 13-trust.png
check "gamepad trusts it" seen 'act update-yes'
check "then asks to install the theme" seen '"kind":"UpdateAsk","question":"Install from'
check "gamepad says not now" seen 'act update-no'
check "nothing installed" test ! -e "$W/data/themes/night"
check "back to the insert screen" shell_on_screen 15-insert-after-no.png
check "Settings > Updates steps to Ask" seen 'act updates ask'
check "never used the keyboard" bash -c "! grep -q 'Key_' '$LOG'"
check "the UI did not panic" bash -c "! grep -qE 'panicked at|thread .* panicked' '$LOG'"
check "no game left running" bash -c '! pgrep -x test-game'

echo
if [ $fails = 0 ]; then echo "STAGE 3 SESSION TEST: PASS"; rm -rf "$W"; else echo "STAGE 3 SESSION TEST: $fails FAILED (log: $LOG)"; fi
[ $fails = 0 ]
