#!/usr/bin/env bash
# Windows games from discs (docs/zircon.md, "Windows games" and "The Windows layer"): a Windows
# game on a UDF disc image is installed, and plays in Zircon's own Wine as the user `player`, in
# a prefix that is a copy of the template prefix (made at the first play), writing next to its
# .exe: the game folder is a writable layer whose changes ride the save, and neither the disc nor
# the install is ever written.
#
#   ZIRCON_WINE=<wine tree> ZIRCON_WINE_PREFIX=<template prefix> tests/windows-disc-test.sh
#   KEEP=1   keep the run's folder (console data, saves, log) for a look afterwards
#
# Needs mkudffs (MKUDFFS=<path>), udisks2, clang + lld (the .exe) and headless gamescope.
# Muted: SDL_AUDIO_DRIVER=dummy. Every game copies the ~430 MB template prefix: set
# WINDOWS_DISC_TEST_DIR to a disk folder (not a RAM disk; reflinks on btrfs).
#
# Test hooks (see tests/install-test.sh): ZIRCON_TEST_LOOP_ONLY / ZIRCON_TEST_LOOP_AS_DISC.
set -uo pipefail
cd "$(dirname "$0")/.."

for var in ZIRCON_WINE ZIRCON_WINE_PREFIX; do
    [ -n "${!var:-}" ] || { echo "set $var (a Wine tree / a template prefix made with it; docs/zircon.md)" >&2; exit 2; }
done
cargo build -q --release --bin zircon || exit 2
make -s -C tests/media/windows-game >/dev/null || exit 2
. tests/discs.sh
in_headless "$0" "$@"
kit_init
export ZIRCON_TEST_LOOP_ONLY=1 ZIRCON_TEST_LOOP_AS_DISC=1
[ "${VISIBLE:-0}" = 1 ] || export SDL_VIDEO_DRIVER=${SDL_VIDEO_DRIVER:-}

ND=$PWD/target/release/zircon
W=$(mktemp -d "${WINDOWS_DISC_TEST_DIR:-${TMPDIR:-/tmp}}/windows-disc.XXXXXX")
LOG=$W/play.log
fails=0
DEV=

ud() { udisksctl "$@" --no-user-interaction; }
cleanup() {
    exec 3>&- 2>/dev/null
    unplug
    [ $fails = 0 ] && [ -z "${KEEP:-}" ] && rm -rf "$W"
}
trap cleanup EXIT
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
count() { grep -cE "$1" "$LOG"; }
wait_for() { # <regex> [nth] [timeout s]
    local re=$1 n=${2:-1} t=${3:-60} i
    for ((i = 0; i < t * 10; i++)); do
        [ "$(count "$re")" -ge "$n" ] && return 0
        sleep 0.1
    done
    echo "  (timed out waiting for \"$re\" #$n)"
    return 1
}
say() { echo "$1" >&3; }
plug() { DEV=$(ud loop-setup -f "$W/$1.img" --read-only | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\..*/\1/p'); }
unplug() {
    [ -n "$DEV" ] || return 0
    ud unmount -b "$DEV" -f >/dev/null 2>&1
    ud loop-delete -b "$DEV" >/dev/null 2>&1
    DEV=
}

echo "== making the discs (UDF images)"
mkdir -p "$W/src"
cp tests/media/windows-game/bin/windows-game.exe "$W/src/"
ID=uuid:c3e71b5a-0d42-4e68-9f1a-6b2d8c4e0b11
IDF=${ID/:/-}
"$MAKER" new-game "$W/disc" --title "Windows Disc Test" --id $ID \
    --launch "platform=windows-x86_64,exec=windows-game.exe" --from "$W/src" >/dev/null || exit 2
novadisc/tools/make-udf-image.sh "$W/disc" "$W/disc.img" WINDOWSTEST >/dev/null || exit 2

echo "== console starts"
mkfifo "$W/in"
mkdir -p "$W/data"
XDG_CACHE_HOME=$W/cache "$ND" play --data-dir "$W/data" --windowed <"$W/in" >"$LOG" 2>&1 &
PLAY=$!
exec 3>"$W/in"
check "insert screen" wait_for "INSERT SCREEN" 1 20
say "language japanese"
check "the language is set" wait_for 'language: japanese' 1 20

SAVE=$W/data/internal-card/saves/$IDF/save
INSTALL=$W/data/installs/$IDF/game
CACHE=$W/cache/zircon/$IDF
pad_count() { cat "$(find "$SAVE/windows" -path '*windows-game/count' 2>/dev/null | head -1)" 2>/dev/null || echo 0; }
beside() { cat "$SAVE/game-dir/beside-exe.txt" 2>/dev/null || echo 0; }

echo "== first insert: install, then the first play copies the template prefix"
plug disc
check "the game is installed from the disc" wait_for 'INSTALLING Windows Disc Test' 1 60
check "the game plays" wait_for 'PLAYING: Windows Disc Test' 1 240
sleep 3
GAME_PID=$(pgrep -f '[w]indows-game.exe' | head -1)
check "the game's process is running" [ -n "$GAME_PID" ]
genv() { tr '\0' '\n' <"/proc/$GAME_PID/environ"; }
check "it runs as player (USER)" bash -c "$(declare -f genv); GAME_PID=$GAME_PID; genv | grep -qx 'USER=player'"
check "its shader cache path is in the cache folder" bash -c "$(declare -f genv); GAME_PID=$GAME_PID; genv | grep -qx 'DXVK_SHADER_CACHE_PATH=$CACHE/shaders'"
check "its Wine prefix is the game's own in the cache folder" bash -c "$(declare -f genv); GAME_PID=$GAME_PID; genv | grep -qx 'WINEPREFIX=$CACHE/prefix'"
check "there is no Proton or Steam variable" bash -c "$(declare -f genv); GAME_PID=$GAME_PID; ! genv | grep -qi 'STEAM_COMPAT\|PROTON'"
say quit
check "quit: safe to remove" wait_for "SAFE TO REMOVE" 1 60
unplug
check "the game's prefix is a copy of the template (its marker is the tree's versions)" cmp -s "$CACHE/prefix/zircon-wine.toml" "$ZIRCON_WINE/versions.toml"
check "the copy carries the template's own files (not a prefix made from scratch)" cmp -s "$CACHE/prefix/.update-timestamp" "$ZIRCON_WINE_PREFIX/.update-timestamp"
check "the prefix is in the cache, not in the save" test -f "$CACHE/prefix/system.reg"
check "C:\\users\\player is the save's Windows folder (the game's working save)" test "$(readlink -f "$CACHE/prefix/drive_c/users/player")" = "$(readlink -f "$W/data/staging/$IDF/slot1/windows")"
check "the game's own output says its user folder is player's" grep -q 'users.player.AppData.Roaming' "$LOG"
check "no other Windows user folder in the prefix" bash -c "! ls '$CACHE/prefix/drive_c/users' | grep -qvxE 'player|Public|Default'"
check "the save holds the Windows user folder (windows/.../count)" bash -c "find '$SAVE/windows' -path '*windows-game/count' | grep -q ."
check "the save holds the registry (user.reg)" test -s "$SAVE/user.reg"
check "no shader cache in the save" bash -c "! find '$SAVE' -iname '*dxvk*' -o -iname '*vkd3d*' -o -iname '*.dxvk-cache' | grep -q ."
check "the shader cache folder is in the cache" test -d "$CACHE/shaders"
check "the game wrote next to its .exe, into the save (beside-exe.txt = 1)" [ "$(beside)" = 1 ]
check "the install holds no such file (it is never written)" test ! -e "$INSTALL/beside-exe.txt"
check "nothing in the install is newer than the install itself" bash -c "[ -z \"\$(find '$INSTALL' -newer '$W/data/installs/$IDF/install.toml' | head -1)\" ]"
check "the disc itself has no such file" test ! -e "$W/disc/game/beside-exe.txt"
C1=$(pad_count)
echo "     counters after the first play: count=$C1 beside-exe=$(beside)"
check "the game counted while it played" [ "$C1" -gt 0 ]

echo "== second insert: no install, the prefix is kept, the game carries on from its save"
n=$(count 'INSTALLING'); p=$(count 'PLAYING: Windows Disc Test')
STAMP=$(stat -c %Y "$CACHE/prefix/zircon-wine.toml")
plug disc
check "plays again" wait_for 'PLAYING: Windows Disc Test' $((p + 1)) 120
check "no new install" [ "$(count 'INSTALLING')" = "$n" ]
sleep 3
say quit
wait_for "SAFE TO REMOVE" 2 60 >/dev/null
unplug
check "the prefix was kept, not copied again" [ "$(stat -c %Y "$CACHE/prefix/zircon-wine.toml")" = "$STAMP" ]
C2=$(pad_count)
check "the save carried on ($C1 -> $C2)" [ "$C2" -gt "$C1" ]
check "beside-exe.txt counted on (2)" [ "$(beside)" = 2 ]
check "no game left running" bash -c '! pgrep -f "[w]indows-game.exe"'
check "no Wine server left running" bash -c '! pgrep -x wineserver'

echo "== a newer Wine updates the prefix before the game starts"
echo 'wine = "wine-0.0 (older)"' >"$CACHE/prefix/zircon-wine.toml"
p=$(count 'PLAYING: Windows Disc Test')
plug disc
check "plays after the update" wait_for 'PLAYING: Windows Disc Test' $((p + 1)) 180
sleep 2
say quit
wait_for "SAFE TO REMOVE" 3 60 >/dev/null
unplug
check "the marker is the tree's again (wineboot -u ran)" cmp -s "$CACHE/prefix/zircon-wine.toml" "$ZIRCON_WINE/versions.toml"

echo "== deleting a game removes its cache (prefix, shader caches) and its working saves"
check "the game's cache folder exists" test -d "$CACHE"
say "delete-install $IDF"
check "the install is deleted" wait_for 'Deleted' 1 30
check "its cache folder is gone" test ! -e "$CACHE"
check "its working saves are gone" test ! -e "$W/data/staging/$IDF"
check "the card's save stays" test -e "$SAVE/windows"

say exit
wait $PLAY
echo
if [ $fails = 0 ]; then echo "WINDOWS DISC TEST: PASS"; else echo "WINDOWS DISC TEST: $fails FAILED (log: $LOG)"; fi
[ $fails = 0 ]
