#!/usr/bin/env bash
# Install test (docs/zircon.md, "Installs"): a game on a disc is installed to the console's
# storage the first time, and plays from there. Read-only exFAT images are attached as loop devices
# through udisks2 (no root); with the test hooks below they count as discs, and reading from a
# "disc" is slowed so the copy can be watched. The text console (`zircon play`) runs inside a
# headless gamescope (tests/headless.sh); the protocol test game is the game.
#
#   tests/install-test.sh
#
# The protocol game is built with the host's toolchain (see tests/test-kit.sh).
#
# Test hooks (never set outside tests; see backend/media/src/udisks.rs, backend/install/src/lib.rs):
#   ZIRCON_TEST_LOOP_ONLY=1     only this user's loop devices count as media
#   ZIRCON_TEST_LOOP_AS_DISC=1  read-only loop devices count as discs
#   ZIRCON_TEST_DISC_MBPS=n     reads from a disc are slowed to n MB/s
#
# What it checks: the first insert shows the install, then plays; the install is complete and holds
# every file; pulling the disc stops the game; a second insert of the same disc starts from
# storage in under 5 s, shows no install and reads no game file from the disc; a disc pulled during
# the install leaves nothing behind; another disc of the same game (other files) installs again;
# deleting an install (Settings > Storage) removes it, and its disc installs it again; a game packed
# over two discs (docs/disc-format.md, "Parts") asks for its second disc, keeps the first one's
# parts through a pulled disc and a restart of the console, and then starts from either disc.
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --bin zircon || exit 2
. tests/discs.sh
in_headless "$0" "$@"
kit_init
export ZIRCON_TEST_LOOP_ONLY=1 ZIRCON_TEST_LOOP_AS_DISC=1
export ZIRCON_TEST_DISC_MBPS=${DISC_MBPS:-2}
[ "${VISIBLE:-0}" = 1 ] || export SDL_VIDEO_DRIVER=dummy

ND=$PWD/target/release/zircon
W=$(mktemp -d)
LOG=$W/play.log
fails=0
declare -A DEV # image name -> loop device

ud() { udisksctl "$@" --no-user-interaction; }
cleanup() {
    exec 3>&- 2>/dev/null
    for name in "${!DEV[@]}"; do unplug "$name"; done
    [ $fails = 0 ] && rm -rf "$W"
}
trap cleanup EXIT
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
count() { grep -cE "$1" "$LOG"; }
# wait_for <regex> [nth occurrence] [timeout s]
wait_for() {
    local re=$1 n=${2:-1} t=${3:-30} i
    for ((i = 0; i < t * 10; i++)); do
        [ "$(count "$re")" -ge "$n" ] && return 0
        sleep 0.1
    done
    echo "  (timed out waiting for \"$re\" #$n)"
    return 1
}
say() { echo "$1" >&3; }
now() { date +%s.%N; }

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
# make_image <name> <label> <source dir>: an exFAT image holding the folder's contents.
make_image() {
    local img=$W/$1.img dev mnt
    truncate -s 48M "$img" && mkfs.exfat -q -L "$2" "$img" >/dev/null || exit 2
    dev=$(ud loop-setup -f "$img" | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\..*/\1/p')
    mnt=$(mount_dev "$dev") || exit 2
    cp -r "$3"/. "$mnt"/ && sync
    ud unmount -b "$dev" >/dev/null && ud loop-delete -b "$dev" >/dev/null
}
# plug <name>: the image goes in read-only, as a disc.
plug() {
    DEV[$1]=$(ud loop-setup -f "$W/$1.img" --read-only | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\..*/\1/p')
    # A loop device's counters outlive its images: what is read from now on is the difference.
    BASE[$1]=$(loop_bytes "$1")
}
declare -A BASE
loop_bytes() { awk '{print $3 * 512}' "/sys/block/$(basename "${DEV[$1]}")/stat"; }
read_bytes() { echo $(($(loop_bytes "$1") - ${BASE[$1]})); }
unplug() {
    local dev=${DEV[$1]:-}
    [ -n "$dev" ] || return 0
    ud unmount -b "$dev" -f >/dev/null 2>&1
    ud loop-delete -b "$dev" >/dev/null 2>&1
    unset "DEV[$1]"
}

echo "== making the discs"
# A game of the protocol test game plus a 6 MB data file, so the install takes a few seconds.
mkgame() { # <out> <title> <data size MB> <id>
    local src=$W/src-$1
    mkdir -p "$src/data"
    cp -r "$KIT/valid/protocol-game/game/." "$src"/
    head -c "$(($3 * 1048576))" /dev/urandom >"$src/data/big.bin"
    "$MAKER" new-game "$W/$1" --title "$2" --id "$4" \
        --launch "platform=linux-x86_64,exec=test-game,protocol=0" --from "$src" >/dev/null || exit 2
}
ID=uuid:6c1f0a52-3b1e-4d8a-9c62-0e4b7d1f9a77
IDF=${ID/:/-}
mkgame disc "Install Test Game" 6 $ID
mkgame disc2 "Install Test Game" 4 $ID
# A set: the data packed on disc 1, the program packed and a plain folder on disc 2.
IDS=uuid:0b7a5f0e-93c4-4f3e-8a55-2f6d1c9b7e10
IDSF=${IDS/:/-}
P=$W/parts-src
mkdir -p "$P/data/data" "$P/extra/more" "$W/set1/parts" "$W/set2/parts" "$P/whole"
head -c 9000000 /dev/urandom >"$P/data/data/big.bin"
head -c 6000000 /dev/urandom >"$P/extra/more/more.bin"
cp -r "$KIT/valid/protocol-game/game" "$P/program"
pack() { mksquashfs "$1" "$2" -comp zstd -b 1M -all-root -no-xattrs -quiet -no-progress >/dev/null || exit 2; }
pack "$P/data" "$W/set1/parts/data.squashfs"
pack "$P/program" "$W/set2/parts/program.squashfs"
cp -r "$P/extra" "$W/set2/parts/extra"
size() { find "$1" -type f -printf '%s\n' | awk '{s += $1} END {print s + 0}'; }
for n in 1 2; do
    cat >"$W/set$n/novadisc.toml" <<MANIFEST
novadisc = 1
id = "$IDS"
title = "Set Test Game"
disc = [$n, 2]
[[launch]]
platform = "linux-x86_64"
exec = "test-game"
protocol = 0
[[part]]
path = "parts/data.squashfs"
size = $(size "$P/data")
disc = 1
[[part]]
path = "parts/program.squashfs"
size = $(size "$P/program")
disc = 2
[[part]]
path = "parts/extra"
size = $(size "$P/extra")
disc = 2
MANIFEST
done
for d in data program extra; do cp -r "$P/$d/." "$P/whole/"; done
for m in disc disc2 set1 set2; do make_image "$m" "OD${m^^}" "$W/$m"; done
INSTALL=$W/data/installs/$IDF

echo "== console starts"
mkfifo "$W/in"
mkdir -p "$W/data"
start_console() {
    XDG_CACHE_HOME=$W/cache "$ND" play --data-dir "$W/data" --windowed <"$W/in" >>"$LOG" 2>&1 &
    PLAY=$!
    exec 3>"$W/in"
}
start_console
check "insert screen" wait_for "INSERT SCREEN"

echo "== the first insert installs the game, then plays it"
plug disc
check "the install is shown with its progress" wait_for 'INSTALLING Install Test Game: [1-9][0-9]* of [0-9]+ bytes' 1 60
check "the game starts after the install" wait_for 'PLAYING: Install Test Game' 1 60
check "the install is complete" test -f "$INSTALL/install.toml"
check "every file is in storage, byte for byte" diff -r "$W/disc/game" "$INSTALL/game"
check "no partial install is left" test -z "$(ls "$W/data/installs" | grep partial)"
check "the game runs from storage, not from the disc" bash -c "pgrep -af test-game | grep -q '$W/data/installs\|cart-$IDF'"

echo "== pulling the disc stops the game"
i=$(count "INSERT SCREEN")
unplug disc
check "back to the insert screen" wait_for "INSERT SCREEN" $((i + 1))
check "no game left running" bash -c '! pgrep -x test-game'

echo "== the same disc again starts from storage at once"
n=$(count "INSTALLING")
p=$(count 'PLAYING: Install Test Game')
t0=$(now)
plug disc
check "plays again" wait_for 'PLAYING: Install Test Game' $((p + 1)) 20
t1=$(now)
dt=$(awk -v a="$t0" -v b="$t1" 'BEGIN { printf "%.1f", b - a }')
check "it started in under 5 s ($dt s)" awk -v d="$dt" 'BEGIN { exit !(d < 5) }'
check "no install was shown" [ "$(count "INSTALLING")" = "$n" ]
check "no game file was read from the disc (read $(read_bytes disc) bytes)" [ "$(read_bytes disc)" -lt 2000000 ]
say quit
wait_for "SAFE TO REMOVE" 1 >/dev/null
unplug disc

echo "== a disc pulled during the install leaves nothing behind"
check "(start clean)" bash -c "rm -rf '$INSTALL' && [ ! -e '$INSTALL' ]"
n=$(count "INSTALLING")
i=$(count "INSERT SCREEN")
plug disc
check "the install begins" wait_for 'INSTALLING Install Test Game: [1-9][0-9]* of' $((n + 1)) 30
unplug disc
check "back to the insert screen" wait_for "INSERT SCREEN" $((i + 1))
sleep 1
check "no install, no partial install" test -z "$(ls "$W/data/installs" 2>/dev/null)"
check "the game never started" [ "$(count 'PLAYING: Install Test Game')" = 2 ]

echo "== another disc of the game (other files) installs again"
plug disc
wait_for 'PLAYING: Install Test Game' 3 60 >/dev/null
say quit
wait_for "SAFE TO REMOVE" 2 >/dev/null
unplug disc
n=$(count "INSTALLING")
plug disc2
check "a different fingerprint installs again" wait_for "INSTALLING" $((n + 1)) 30
check "and plays" wait_for 'PLAYING: Install Test Game' 4 60
check "storage holds the new disc's files" diff -r "$W/disc2/game" "$INSTALL/game"
say quit
wait_for "SAFE TO REMOVE" 3 >/dev/null
unplug disc2

echo "== deleting from Storage"
say settings
check "Settings lists the install" wait_for 'SETTINGS: .*installed games: 1'
say "delete-install $IDF"
check "it is deleted" wait_for 'SETTINGS: .*installed games: 0'
check "its folder is gone" test ! -e "$INSTALL"
plug disc2
check "its disc installs it again" wait_for 'PLAYING: Install Test Game' 5 60
say quit
wait_for "SAFE TO REMOVE" 4 >/dev/null
unplug disc2
check "no game left running" bash -c '! pgrep -x test-game'

echo "== a game packed over two discs"
SET=$W/data/installs/$IDSF
plug set1
check "it asks for disc 2" wait_for 'INSERT DISC 2 of 2: Set Test Game' 1 60
check "and is not started" [ "$(count 'PLAYING: Set Test Game')" = 0 ]
a=$(count 'INSERT DISC 2 of 2')
unplug set1
check "it still asks with disc 1 out" wait_for 'INSERT DISC 2 of 2' $((a + 1))
plug set2
check "disc 2 installs, from where disc 1 ended" wait_for 'INSTALLING Set Test Game: [1-9][0-9]{7,} of' 1 30
unplug set2
check "pulled halfway, it asks for disc 2 again" wait_for 'INSERT DISC 2 of 2' $((a + 2))
sleep 1
check "disc 1's parts are still in" test -f "$SET.partial/game/data/big.bin"
check "nothing of disc 2's broken-off part is" test ! -e "$SET.partial/part"

echo "== the console restarts and the set goes on"
say exit
wait $PLAY
exec 3>&-
i=$(count "INSERT SCREEN")
start_console
check "insert screen" wait_for "INSERT SCREEN" $((i + 1))
plug set2
check "disc 2 completes it and it plays" wait_for 'PLAYING: Set Test Game' 1 60
check "every part is in, byte for byte" diff -r "$P/whole" "$SET/game"
check "nothing of the work is left" [ "$(ls "$SET" | sort | tr '\n' ' ')" = "game install.toml " ]
check "no partial install is left" test ! -e "$SET.partial"
s=$(count "SAFE TO REMOVE")
say quit
wait_for "SAFE TO REMOVE" $((s + 1)) >/dev/null
unplug set2
n=$(count 'INSTALLING Set Test Game')
plug set1
check "disc 1 starts it too" wait_for 'PLAYING: Set Test Game' 2 20
check "with no install" [ "$(count 'INSTALLING Set Test Game')" = "$n" ]
say quit
wait_for "SAFE TO REMOVE" $((s + 2)) >/dev/null
unplug set1
check "no game left running" bash -c '! pgrep -x test-game'

say exit
wait $PLAY
echo
if [ $fails = 0 ]; then echo "INSTALL TEST: PASS"; else echo "INSTALL TEST: $fails FAILED (log: $LOG)"; fi
[ $fails = 0 ]
