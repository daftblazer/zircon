#!/usr/bin/env bash
# Stage 2 exit test: "plug in a stick and the test game boots; pull the card and no save is lost."
#
# Game sticks are exFAT images and memory cards are btrfs images (mkfs.btrfs --rootdir, no root
# needed), attached as loop devices through udisks2, so detection, mounting and removal go
# through the same udisks2 path as real USB drives. A pull is
# an unmount + detach while the game runs. Headless unless VISIBLE=1. The protocol game is built
# with the host's toolchain (see tests/test-kit.sh).
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --bin zircon || exit 2
. tests/discs.sh
in_headless "$0" "$@"
kit_init
[ "${VISIBLE:-0}" = 1 ] || export SDL_VIDEO_DRIVER=dummy

ND=$PWD/target/release/zircon
# Images are big: on disk (/tmp is a RAM disk).
W=$(mktemp -d -p "$HOME/.cache" zircon-stage2.XXXXXX)
LOG=$W/play.log
fails=0
declare -A DEV # image name -> loop device

ud() { udisksctl "$@" --no-user-interaction; }
cleanup() {
    exec 3>&- 2>/dev/null
    for name in "${!DEV[@]}"; do unplug "$name" quiet; done
    [ $fails = 0 ] && rm -rf "$W"
}
trap cleanup EXIT

check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
# wait_for <regex> [nth occurrence] [timeout s]
wait_for() {
    local re=$1 n=${2:-1} t=${3:-15} i
    for ((i = 0; i < t * 10; i++)); do
        [ "$(grep -cE "$re" "$LOG")" -ge "$n" ] && return 0
        sleep 0.1
    done
    echo "  (timed out waiting for \"$re\" #$n)"
    return 1
}
say() { echo "$1" >&3; }
# The answer to the test game's own "which memory card?" question.
export TEST_GAME_PICKS=$W/pick
pick() { echo "$1" >"$W/pick.new" && mv "$W/pick.new" "$W/pick"; }
# count <regex>: occurrences logged so far (to wait for the next one with wait_for).
count() { grep -cE "$1" "$LOG"; }

# mount_dev <device>: where it's mounted. A desktop automounter (udiskie) may get there first.
mount_dev() {
    local mnt i
    mnt=$(ud mount -b "$1" 2>/dev/null | sed -n 's/^Mounted .* at \(.*\)$/\1/p')
    for ((i = 0; i < 50 && ${#mnt} == 0; i++)); do
        mnt=$(findmnt -n -o TARGET "$1" | head -1)
        [ -n "$mnt" ] || sleep 0.1
    done
    [ -n "$mnt" ] || { echo "can't mount $1" >&2; exit 2; }
    echo "$mnt"
}
# make_image <name> <label> <source dir> [size]: an exFAT image holding the folder's contents.
make_image() {
    local img=$W/$1.img dev mnt
    truncate -s "${4:-32M}" "$img" && mkfs.exfat -q -L "$2" "$img" >/dev/null || exit 2
    dev=$(ud loop-setup -f "$img" | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\..*/\1/p')
    mnt=$(mount_dev "$dev") || exit 2
    cp -r "$3"/. "$mnt"/ && sync
    ud unmount -b "$dev" >/dev/null && ud loop-delete -b "$dev" >/dev/null
}
# make_card_image <name> <label> <source dir>: a btrfs memory card image holding the folder's
# contents; every saves/<id>/save[.tmp|.new] folder in it is a subvolume, as on a real card.
make_card_image() {
    local img=$W/$1.img sub=() d
    truncate -s 256M "$img" || exit 2
    for d in "$3"/saves/*/save "$3"/saves/*/save.tmp "$3"/saves/*/save.new; do
        [ -d "$d" ] && sub+=(--subvol "rw:${d#"$3"/}")
    done
    mkfs.btrfs -q -f -L "$2" --rootdir "$3" "${sub[@]}" "$img" >/dev/null || exit 2
}
plug() { DEV[$1]=$(ud loop-setup -f "$W/$1.img" | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\..*/\1/p'); }
# The console mounted it; a pull is: filesystem gone, then the device gone.
unplug() {
    local dev=${DEV[$1]:-}
    [ -n "$dev" ] || return 0
    ud unmount -b "$dev" -f >/dev/null 2>&1
    ud loop-delete -b "$dev" >/dev/null 2>&1
    unset "DEV[$1]"
}
mounted_at() { findmnt -n -o TARGET "${DEV[$1]}"; }

echo "== making media with novadisc-maker"
export XDG_CACHE_HOME=$W/cache
# Only the loop devices made here: a real stick or disc in this machine stays out of the test.
export ZIRCON_TEST_LOOP_ONLY=1
protocol_disc "$W/cart" "Zircon Test Cartridge" || exit 2
"$MAKER" card "$W/card" --name "Card A" >/dev/null || exit 2
"$MAKER" card "$W/cardb" --name "Card B" >/dev/null || exit 2
# A game made for a platform this console doesn't run.
"$MAKER" new-game "$W/nocore" --title "Needs Another Platform" \
    --launch "platform=linux-aarch64,exec=test-game,protocol=0" \
    --from "$KIT/valid/protocol-game/game" >/dev/null || exit 2
protocol_disc "$W/cart2" "Zircon Two Player Test" 2 || exit 2
protocol_disc "$W/cart4" "Zircon Four Player Test" 4 || exit 2
"$MAKER" card "$W/cardc" --name "Card C" >/dev/null || exit 2
"$MAKER" card "$W/cardd" --name "Card D" >/dev/null || exit 2
# A plain game (no protocol), and one that quits from its own menu.
plain_disc "$W/plain" "Plain Game" || exit 2
plain_disc "$W/plainexit" "Plain Game That Quits" 20 || exit 2
PLAIN_ID=$(disc_id "$W/plain")
# A game the test game starts and then fails on: the console shows the game's reason.
notitle_game=$(mktemp -d)
cp -r "$KIT/valid/protocol-game/game/." "$notitle_game"/
echo "FAIL: This game's data is damaged" >"$notitle_game/title.txt"
"$MAKER" new-game "$W/notitle" --title "Fails At Start" \
    --launch "platform=linux-x86_64,exec=test-game,protocol=0" \
    --from "$notitle_game" >/dev/null || exit 2
rm -rf "$notitle_game"
cp -r "$KIT/invalid/newer-format" "$W/future"
cp -r "$KIT/invalid/old-format" "$W/oldformat"
CART_ID=$(disc_id "$W/cart")
CART2_ID=$(disc_id "$W/cart2")
CART4_ID=$(disc_id "$W/cart4")
# A card whose save was being written when it was pulled: save.tmp is half done, save/ is the old one.
"$MAKER" card "$W/cardr" --name "Card R" >/dev/null || exit 2
mkdir -p "$W/cardr/saves/$CART_ID/save" "$W/cardr/saves/$CART_ID/save.tmp"
echo 7 >"$W/cardr/saves/$CART_ID/save/counter.txt"
echo 99 >"$W/cardr/saves/$CART_ID/save.tmp/counter.txt"
# A card from before the btrfs format: card.toml on exFAT.
"$MAKER" card "$W/cardx" --name "Card X" >/dev/null || exit 2
for m in cart cart2 cart4 nocore future oldformat plain plainexit notitle; do make_image "$m" "OD${m^^}" "$W/$m"; done
# Big enough to become btrfs (mkfs.btrfs needs about 110 MB).
make_image cardx NDCARDX "$W/cardx" 256M
for m in card cardb cardc cardd cardr; do make_card_image "$m" "OD${m^^}" "$W/$m"; done
check "10 exFAT and 5 btrfs images made" [ "$(ls "$W"/*.img | wc -l)" = 15 ]

echo "== console starts (udisks2)"
mkfifo "$W/in"
mkdir -p "$W/data"
"$ND" play --data-dir "$W/data" --windowed <"$W/in" >"$LOG" 2>&1 &
PLAY=$!
exec 3>"$W/in"
check "insert screen" wait_for "INSERT SCREEN"

echo "== plug in the card, then the cartridge: the test game boots"
plug card
check "card detected" wait_for 'card: memory card "Card A"'
plug cart
check "cartridge boots" wait_for 'PLAYING: Zircon Test Cartridge \(saves to Card A\)'
check "the game was installed from the disc" [ -f "$W/data/installs/$CART_ID/install.toml" ]
check "the install holds the game" [ -f "$W/data/installs/$CART_ID/game/test-game" ]
check "game autosaves to the card (10 s of play)" wait_for 'SAVED to memory card "Card A"' 1 20
CARD_MNT=$(mounted_at card)
check "card holds the save (10)" [ "$(cat "$CARD_MNT/saves/$CART_ID/save/counter.txt" 2>/dev/null)" = 10 ]
check "card holds meta.toml" grep -q 'title = "Zircon Test Cartridge"' "$CARD_MNT/saves/$CART_ID/meta.toml"

echo "== pull the card mid-game"
sleep 2.5
unplug card
check "game pauses: memory card removed" wait_for "CARD REMOVED"
say resume
check "resume refused until a card is back" wait_for "Insert a memory card, or choose Save to internal memory"
say quit
check "quit keeps the saves on the console" wait_for "SAVES WAITING: Saves are kept on the console"
check "safe to remove" wait_for "SAFE TO REMOVE"
STAGED=$(cat "$W/data/staging/$CART_ID/slot1/counter.txt")
check "staging holds the newer save (12, past the card's 10)" [ "$STAGED" -ge 12 ]
check "staging is marked unsynced" grep -q "dirty = true" "$W/data/staging/$CART_ID/slot1.toml"

echo "== put the card back: the waiting save is written"
plug card
check "pending save written to the card" wait_for 'SAVED to memory card "Card A"' 2
CARD_MNT=$(mounted_at card)
check "card now holds the newer save ($STAGED)" [ "$(cat "$CARD_MNT/saves/$CART_ID/save/counter.txt")" = "$STAGED" ]
HIST=$(ls -d "$CARD_MNT/saves/$CART_ID"/history/* 2>/dev/null)
check "two saves: the card holds one history entry" [ "$(echo "$HIST" | grep -c .)" = 1 ]
check "the history entry is the previous save (10)" [ "$(cat "$(echo "$HIST" | tail -1)/counter.txt" 2>/dev/null)" = 10 ]
check "the entry is named by its time (YYYYMMDDTHHMMSSZ)" bash -c "basename '$(echo "$HIST" | tail -1)' | grep -qE '^[0-9]{8}T[0-9]{6}Z$'"
check "save/ is a btrfs subvolume, the history entry a read-only one" bash -c "
    [ \"\$(stat -c %i '$CARD_MNT/saves/$CART_ID/save')\" = 256 ] &&
    [ \"\$(btrfs property get -ts '$(echo "$HIST" | tail -1)' ro)\" = ro=true ]" 
check "no half-finished sync folders" [ -z "$(ls -d "$CARD_MNT/saves/$CART_ID"/save.{tmp,new,bak} 2>/dev/null)" ]
check "the card is btrfs, open to everyone (0777 save, 0666 meta.toml)" bash -c "
    [ \"\$(findmnt -n -o FSTYPE '$CARD_MNT')\" = btrfs ] &&
    [ \"\$(stat -c %a '$CARD_MNT/saves/$CART_ID/save')\" = 777 ] &&
    [ \"\$(stat -c %a '$CARD_MNT/saves/$CART_ID/meta.toml')\" = 666 ]" 

echo "== reinsert the cartridge: it plays again from the card's save"
unplug cart
plug cart
check "cartridge boots again" wait_for 'PLAYING: Zircon Test Cartridge' 2

echo "== pull the cartridge mid-game: the game stops"
sleep 2.7
ci=$(count "INSERT SCREEN"); cv=$(count 'SAVED to memory card "Card A"')
unplug cart
check "save written as it stops" wait_for 'SAVED to memory card "Card A"' $((cv + 1))
check "back to the insert screen, no paused menu" wait_for "INSERT SCREEN" $((ci + 1))
check "no 'safe to remove' for a cartridge already out" [ "$(grep -c "SAFE TO REMOVE" "$LOG")" -eq 1 ]
check "card counter moved on from $STAGED" [ "$(cat "$(mounted_at card)/saves/$CART_ID/save/counter.txt")" -gt "$STAGED" ]

echo "== two cards: the game asks, the game's own question is answered"
A_BEFORE=$(cat "$(mounted_at card)/saves/$CART_ID/save/counter.txt")
plug cardb
check "second card detected" wait_for 'card: memory card "Card A"' 3
plug cart
check "the game asks which card to load from" wait_for 'CHOOSE CARD to load: 1\) Card A \[has a save\]  2\) Card B  3\) Internal memory'
pick 2
check "saves go to Card B" wait_for 'info: Saves go to memory card "Card B"'
sleep 2.2
say quit
check "quit saves to Card B" wait_for 'SAVED to memory card "Card B"'
wait_for "SAFE TO REMOVE" 2 >/dev/null
check "Card B holds a fresh save (played from 0)" [ "$(cat "$(mounted_at cardb)/saves/$CART_ID/save/counter.txt")" -le 3 ]
check "Card A's save untouched" [ "$(cat "$(mounted_at card)/saves/$CART_ID/save/counter.txt")" = "$A_BEFORE" ]
unplug cart
plug cart
check "asks again on the next boot" wait_for 'CHOOSE CARD to load' 2
pick 1
check "loads Card A's save" wait_for "game \| test-game: card chosen: Card A \(counter $A_BEFORE\)"
say quit
wait_for "SAFE TO REMOVE" 3 >/dev/null
unplug cart

echo "== a two-card game: slot 2 is player 2's card"
plug cart2
check "slot 1 asked as usual" wait_for 'CHOOSE CARD to load: 1\) Card A  2\) Card B  3\) Internal memory'
pick 1
check "slot 2 offers only what slot 1 isn't using" wait_for 'CHOOSE CARD for slot 2 to load: 1\) Card B  2\) Internal memory'
pick 1
check "slot 2 gets Card B" wait_for 'info: Slot 2 saves go to memory card "Card B"'
check "the game got slot 2's save dir" wait_for 'game \| test-game: slot 2 card: Card B'
check "one sync writes both cards" wait_for 'SAVED to memory card "Card A" and memory card "Card B"' 1 20
say quit
wait_for "SAFE TO REMOVE" 4 >/dev/null
P1=$(cat "$(mounted_at card)/saves/$CART2_ID/save/counter.txt" 2>/dev/null)
P2=$(cat "$(mounted_at cardb)/saves/$CART2_ID/save/counter.txt" 2>/dev/null)
both_saved() { [ -n "$P1" ] && [ "$P1" -ge 10 ] && [ "$P2" = "$P1" ]; }
check "each card holds its player's save ($P1, $P2)" both_saved
check "slot 2 staged in its own folder" [ -f "$W/data/staging/$CART2_ID/slot2/counter.txt" ]
unplug cart2

echo "== pull player 2's card mid-game"
c1=$(count 'CHOOSE CARD to load'); c2=$(count 'CHOOSE CARD for slot 2')
plug cart2
wait_for 'CHOOSE CARD to load' $((c1 + 1)) >/dev/null
pick 1
wait_for 'CHOOSE CARD for slot 2' $((c2 + 1)) >/dev/null
pick 1
check "player 2's save loaded" wait_for "game \| test-game: slot 2 card: Card B \(counter $P2\)"
sleep 1.5
unplug cardb
check "game pauses: memory card removed" wait_for "CARD REMOVED" 2
plug cardb
check "card back: slot 2 synced, can resume" wait_for "CAN RESUME" 1
say resume
sleep 1.2
say quit
wait_for "SAFE TO REMOVE" 5 >/dev/null
check "player 2's card moved on from $P2" [ "$(cat "$(mounted_at cardb)/saves/$CART2_ID/save/counter.txt")" -gt "$P2" ]
unplug cart2

echo "== player 2 without a card"
c1=$(count 'CHOOSE CARD to load'); c2=$(count 'CHOOSE CARD for slot 2')
plug cart2
wait_for 'CHOOSE CARD to load' $((c1 + 1)) >/dev/null
pick 1
wait_for 'CHOOSE CARD for slot 2' $((c2 + 1)) >/dev/null
pick cancel
check "slot 2 left empty" wait_for 'game \| test-game: slot 2 card: \(none\)'
say quit
wait_for "SAFE TO REMOVE" 6 >/dev/null
unplug cart2

echo "== a four-card game (multitap-style): one card per player"
n=$(count 'card: memory card')
plug cardc
plug cardd
wait_for 'card: memory card' $((n + 2)) >/dev/null
plug cart4
check "slot 1 offers all four cards" wait_for 'CHOOSE CARD to load: 1\) Card A  2\) Card B  3\) Card C  4\) Card D  5\) Internal memory'
pick 1
check "slot 2 leaves out Card A" wait_for 'CHOOSE CARD for slot 2 to load: 1\) Card B  2\) Card C  3\) Card D  4\) Internal memory\.'
pick 1
check "slot 3 leaves out Cards A and B" wait_for 'CHOOSE CARD for slot 3 to load: 1\) Card C  2\) Card D  3\) Internal memory\.'
pick 1
check "slot 4 leaves out Cards A, B and C" wait_for 'CHOOSE CARD for slot 4 to load: 1\) Card D  2\) Internal memory\.'
pick 1
check "the game got slot 4's save dir" wait_for 'game \| test-game: slot 4 card: Card D'
check "one sync writes all four cards" wait_for 'SAVED to memory card "Card A" and memory card "Card B" and memory card "Card C" and memory card "Card D"' 1 20

echo "== pull two players' cards at once"
unplug cardc
check "the warning names the card and its slot" wait_for 'CARD REMOVED: Card C \(slot 3\) removed'
unplug cardd
sleep 0.5
plug cardd
check "Card D goes back to slot 4; still waiting for Card C" wait_for 'CARD REMOVED: Card C \(slot 3\) removed' 3
c=$(count "CAN RESUME")
check "not resumable while Card C is out" [ "$c" = 1 ]
plug cardc
check "both back: can resume" wait_for "CAN RESUME" 2
say resume
sleep 1.2
say quit
wait_for "SAFE TO REMOVE" 7 >/dev/null
cnt() { cat "$(mounted_at "$1")/saves/$CART4_ID/save/counter.txt" 2>/dev/null; }
Q1=$(cnt card); Q2=$(cnt cardb); Q3=$(cnt cardc); Q4=$(cnt cardd)
four_saved() { [ -n "$Q1" ] && [ "$Q1" -ge 11 ] && [ "$Q2" = "$Q1" ] && [ "$Q3" = "$Q1" ] && [ "$Q4" = "$Q1" ]; }
check "every player's card holds their save ($Q1, $Q2, $Q3, $Q4)" four_saved
CARDD_ID=$(sed -n 's/^id = "\(.*\)"/\1/p' "$W/cardd/card.toml")
check "slot 4 still syncs to Card D (not swapped with C)" grep -q "target = \"card:$CARDD_ID\"" "$W/data/staging/$CART4_ID/slot4.toml"
unplug cart4
unplug cardc
unplug cardd
unplug cardb

echo "== the console's language reaches the game (locale.language, ISO 639-2)"
say "language japanese"
check "console language set" wait_for 'SETTINGS: .*language: japanese'
cs=$(count "SAFE TO REMOVE")
plug cart
check "the game gets the language" wait_for 'game \| test-game: language jpn'
say quit
wait_for "SAFE TO REMOVE" $((cs + 1)) >/dev/null
unplug cart
say "language english"
wait_for 'SETTINGS: .*language: english' >/dev/null

echo "== a plain game: the console drives it with signals, its home is its save"
cs=$(count "SAFE TO REMOVE")
plug plain
check "it plays, saving to the default card" wait_for 'PLAYING: Plain Game \(saves to Card A\)'
check "started with no arguments, the save dir as its home" wait_for 'game \| plain-game: start at 0, 0 arguments, home /'
sleep 1
sv=$(count 'SAVED to memory card "Card A"')
say menu
check "the menu pauses it" wait_for "PAUSED"
check "its saves sync when the menu opens" wait_for "SAVED to memory card \"Card A\"" $((sv + 1))
plain_count() { cat "$(mounted_at card)/saves/$PLAIN_ID/save/.local/share/plain-game/count" 2>/dev/null || echo 0; }
staged() { cat "$W/data/staging/$PLAIN_ID/"*/.local/share/plain-game/count 2>/dev/null | head -1; }
P1=$(plain_count); S1=$(staged); sleep 1; S2=$(staged)
check "the card holds what it saved under its home ($P1)" [ "$P1" -gt 0 ]
check "a paused game doesn't run ($S1 = $S2)" [ "$S1" = "$S2" ]
say resume
check "resume" wait_for "RESUMED"
sleep 1
say quit
check "quit" wait_for "SAFE TO REMOVE" $((cs + 1))
P2=$(plain_count)
check "the save on the card grew after resume ($P1 -> $P2)" [ "$P2" -gt "$P1" ]
unplug plain
cu=$(count 'stopped unexpectedly')
plug plainexit
check "a game that quits from its own menu ends normally" wait_for "SAFE TO REMOVE" $((cs + 2))
check "not reported as a crash" [ "$(count 'stopped unexpectedly')" = "$cu" ]
unplug plainexit

echo "== a card pulled in the middle of a save repairs to the old save"
plug cardr
sleep 3
RM=$(mounted_at cardr)/saves/$CART_ID
check "its save.tmp is still there before anything reads it" [ -d "$RM/save.tmp" ]
say saves
check "the save manager lists it" wait_for 'SAVE MANAGER:.*Card R \(1 saves\)'
check "reading it deleted the half-written save.tmp" [ ! -e "$RM/save.tmp" ]
check "the old save is the current one (7)" [ "$(cat "$RM/save/counter.txt")" = 7 ]
check "no history entry was made" [ -z "$(ls -A "$RM/history" 2>/dev/null)" ]
unplug cardr

echo "== a card.toml on a drive that isn't btrfs needs formatting"
plug cardx
check "the console says so" wait_for 'info: This card needs formatting'
say saves
check "the save manager offers to format it" wait_for 'DRIVE /org/freedesktop/UDisks2/block_devices/loop[0-9]+ \(Card X, needs formatting\)'
check "no save was written to it" [ -z "$(ls -A "$(mounted_at cardx)/saves" 2>/dev/null)" ]
XKEY=$(grep -oE 'DRIVE /org/freedesktop/UDisks2/block_devices/loop[0-9]+ \(Card X' "$LOG" | tail -1 | cut -d' ' -f2)
say "format $XKEY"
check "formatting it makes a memory card" wait_for 'info: The drive is now a memory card' 1 60
say saves
check "the save manager lists the new card" wait_for 'SAVE MANAGER:.*Memory Card \(0 saves\)'
XM=$(mounted_at cardx)
check "it is btrfs now, with card.toml (format 1) and saves/ open to everyone" bash -c "
    [ \"\$(findmnt -n -o FSTYPE '$XM')\" = btrfs ] && grep -q '^format = 1' '$XM/card.toml' &&
    [ \"\$(stat -c %a '$XM/card.toml')\" = 666 ] && [ \"\$(stat -c %a '$XM/saves')\" = 777 ]"
unplug cardx

echo "== discs that can't play show one clear message"
plug nocore
check "a disc made for another platform: what it offers" wait_for "PROBLEM: This console can't run this disc. It offers: Linux aarch64"
unplug nocore
plug future
check "newer format" wait_for "PROBLEM: This disc needs a newer player"
unplug future
plug oldformat
check "experimental format" wait_for "PROBLEM: This disc was made with an experimental format"
unplug oldformat
plug notitle
check "a game that can't start: its own reason, not a generic one" wait_for "PROBLEM: This game's data is damaged"
unplug notitle

echo "== the console never wrote to the cartridge"
cp=$(count 'PLAYING'); cs=$(count "SAFE TO REMOVE")
plug cart
wait_for 'PLAYING' $((cp + 1)) >/dev/null || true
say quit
wait_for "SAFE TO REMOVE" $((cs + 1)) >/dev/null
unplug cart
say exit
wait $PLAY
CART_FILES=$(cd "$W/cart" && find . -type f | sort | md5sum)
make_mnt=$(mktemp -d)
dev=$(ud loop-setup -r -f "$W/cart.img" | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\..*/\1/p')
mnt=$(mount_dev "$dev") || exit 2
check "cartridge holds exactly what the maker put there" [ "$(cd "$mnt" && find . -type f | sort | md5sum)" = "$CART_FILES" ]
ud unmount -b "$dev" >/dev/null; ud loop-delete -b "$dev" >/dev/null; rmdir "$make_mnt"

echo
if [ $fails = 0 ]; then echo "STAGE 2 EXIT TEST: PASS"; else echo "STAGE 2 EXIT TEST: $fails FAILED (log: $LOG)"; fi
[ $fails = 0 ]
