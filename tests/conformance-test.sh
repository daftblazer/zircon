#!/usr/bin/env bash
# Conformance test: runs every medium of the OpenDisc conformance kit (docs/test-discs.md)
# through Zircon and checks the items of that checklist that can be automated, printing one
# PASS or FAIL line per item. `CONFORMANCE TEST PASS` is printed only when every item ran and
# passed: an item that could not run (a kit part skipped, no Wine) is a FAIL.
#
#   ZIRCON_WINE=<wine tree> ZIRCON_WINE_PREFIX=<template prefix> tests/conformance-test.sh
#
# The media are folders in a watched media folder (`zircon play --media-dir`), so the console
# sees them like inserted drives; game runs happen inside a headless gamescope, muted. Needs
# a C compiler and SDL3 for the protocol game (see tests/test-kit.sh), Zircon's Wine
# (ZIRCON_WINE, ZIRCON_WINE_PREFIX) and clang + lld for the Windows game. Not automated here: the rows
# that need a person looking at a screen (G5's art actually drawn) or a second machine.
set -uo pipefail
cd "$(dirname "$0")/.."

for var in ZIRCON_WINE ZIRCON_WINE_PREFIX; do
    [ -n "${!var:-}" ] || { echo "set $var (a Wine tree / a template prefix made with it; docs/zircon.md)" >&2; exit 2; }
done
cargo build -q --release --bin zircon || exit 2
. tests/discs.sh
in_headless "$0" "$@"
kit_init
[ "${VISIBLE:-0}" = 1 ] || export SDL_VIDEO_DRIVER=dummy
# A shell game that stays up long enough to look at it.
export OPENDISC_CONFORMANCE_SECONDS=6

OD=$PWD/target/release/zircon
W=$(mktemp -d)
LOG=$W/play.log
M=$W/media
mkdir -p "$M" "$W/data"
SUPPORTED_ITEMS="D1 D2 D3 D4 D5 R1 R2 R3 R4 R5 R6 R7 R8 R15 G1 G2 G3 G4 G5 G6 G8 P1 P2 P3 P4 P5 P6 P7 P8 P9 C1 C2 C3 C4 C5"
declare -A RESULT
fails=0
cleanup() {
    exec 3>&- 2>/dev/null
    chmod -R u+w "$M" 2>/dev/null
    [ $fails = 0 ] && rm -rf "$W"
}
trap cleanup EXIT

# item <id> <description> <command...>: one line per item.
item() {
    local id=$1 what=$2; shift 2
    if "$@" >/dev/null 2>&1; then RESULT[$id]=PASS; echo "PASS $id $what"
    else RESULT[$id]=FAIL; echo "FAIL $id $what"; fails=$((fails + 1)); fi
}
# step <description> <command...>: a check that is no item of its own; failing fails the run.
count() { grep -cE "$1" "$LOG"; }
wait_for() { # <regex> [nth] [timeout s]
    local re=$1 n=${2:-1} t=${3:-30} i
    for ((i = 0; i < t * 10; i++)); do
        [ "$(count "$re")" -ge "$n" ] && return 0
        sleep 0.1
    done
    return 1
}
say() { echo "$1" >&3; }
plug() { cp -r "$2" "$M/$1"; }
unplug() { chmod -R u+w "$M/$1" 2>/dev/null; rm -rf "$M/$1"; sleep 1; }
readonly_disc() { plug "$1" "$2"; chmod -R a-w "$M/$1"; }
# Content and layout of a medium (not its permissions: a read-only copy differs in those).
tree_hash() { (cd "$1" && find . -type f -exec md5sum {} + | sort | md5sum; find . -type f -printf '%p %s\n' | sort | md5sum; find . -type d | sort | md5sum); }
# after <regex> <command...>: the number of matches before, then the command, then waits for one more.
nth() { count "$1"; }
title_of() { toml_get "$1/opendisc.toml" title; }
check_out() { "$OD" media check "$1" 2>&1; }

# ---- detection that needs no console --------------------------------------------------------
all_valid_recognized() {
    local d out
    for d in "$KIT"/valid/*/; do
        out=$(check_out "$d") || return 1
        grep -q "^game \"$(title_of "$d")\"" <<<"$out" || { echo "$d: $out" >&2; return 1; }
    done
}
item D1 "every valid disc is recognised as an Open Game Disc and shows its title" all_valid_recognized
mkdir "$W/empty"
item D2 "an empty folder is not ours" bash -c "'$OD' media check '$W/empty' | grep -q 'not a Zircon medium'"
item D3 "a memory card is recognised and shows its name" bash -c "'$OD' media check '$KIT/cards/blank' | grep -q 'memory card \"Conformance card (blank)\"'"
item D4 "a video disc goes to the video player, not the game starter" bash -c "'$OD' media check opendisc/video/test-discs/synthetic | grep -q '^video '"
cp -r "$KIT/valid/shell-linux" "$W/both" && cp "$KIT/cards/blank/card.toml" "$W/both/card.toml"
item D5 "a medium with opendisc.toml and card.toml is a game disc" bash -c "'$OD' media check '$W/both' | grep -q '^game '"
item G4 "both discs of a set are the same game, discs 1 and 2 of 2" bash -c "
    a=\$('$OD' media check '$KIT/valid/set-1of2' | head -1); b=\$('$OD' media check '$KIT/valid/set-2of2' | head -1)
    [ \"\${a%%, disc *}\" = \"\${b%%, disc *}\" ] && grep -q 'disc 1/2' <<<\"\$a\" && grep -q 'disc 2/2' <<<\"\$b\"
    [ \"\$(sed -n 's/^id = //p' '$KIT/valid/set-1of2/opendisc.toml')\" = \"\$(sed -n 's/^id = //p' '$KIT/valid/set-2of2/opendisc.toml')\" ]"
item C5 "a card with format = 5 is refused as needing a newer player" bash -c "
    mkdir '$W/card5' && sed 's/^format = .*/format = 5/' '$KIT/cards/blank/card.toml' > '$W/card5/card.toml'
    '$OD' media check '$W/card5' | grep -q 'unusable'"

# ---- the console session --------------------------------------------------------------------
mkfifo "$W/in"
XDG_CACHE_HOME=$W/cache "$OD" play --media-dir "$M" --data-dir "$W/data" --windowed <"$W/in" >"$LOG" 2>&1 &
PLAY=$!
exec 3>"$W/in"
wait_for "INSERT SCREEN" 1 20 || { echo "the console didn't start"; exit 2; }

# A memory card in: D3 on screen.
plug cardA "$KIT/cards/blank"
item D3 "(console) the card is shown by its name" wait_for 'card: memory card "Conformance card \(blank\)"'

# D2 on screen: an empty folder starts nothing and shows nothing.
n=$(count "LOADING|PROBLEM|PLAYING")
plug empty "$W/empty"; sleep 3; unplug empty
item D2 "(console) an empty stick starts and shows nothing" bash -c "[ \"\$(grep -cE 'LOADING|PROBLEM|PLAYING' '$LOG')\" = $n ]"

echo "== refusing invalid discs"
refuse() { # id disc regex
    local n
    n=$(count "PROBLEM: .*($3)")
    plug "inv-$2" "$KIT/invalid/$2"
    item "$1" "$2 is refused: $3" wait_for "PROBLEM: .*($3)" $((n + 1)) 15
    unplug "inv-$2"
}
refuse R1 old-format "experimental format"
refuse R2 newer-format "needs a newer player"
refuse R3 unknown-platform "needs a newer player"
refuse R4 runtime-field "runtime. field, which no longer exists"
refuse R5 saves-field "saves. field, which no longer exists"
refuse R15 tested-with-field "tested_with. field, which no longer exists"
refuse R6 missing-exec "does not exist in game"
refuse R7 exec-outside-game "relative path inside game"
refuse R8 no-launch "no \[\[launch\]\] entry"

echo "== starting games"
SHELL_ID=$(disc_id "$KIT/valid/shell-linux")
before=$(tree_hash "$KIT/valid/shell-linux")
t0=$(date +%s.%N)
readonly_disc shell "$KIT/valid/shell-linux"
item P9 "a game that never speaks the protocol starts without waiting for ready" wait_for 'PLAYING: Conformance: shell game' 1 30
t1=$(date +%s.%N)
item G8 "a read-only medium plays" [ -d "$M/shell" ]
item G1 "the program runs with its folder as the working directory" bash -c "
    for i in \$(seq 1 50); do p=\$(sed -n 's/.*OPENDISC-CONFORMANCE ran in //p' '$LOG' | head -1); [ -n \"\$p\" ] && break; sleep 0.1; done
    [ -n \"\$p\" ] && [ -f \"\$p/hello.sh\" ]"
item G1 "(marker) the game wrote its marker where the console keeps the game's saves" bash -c "
    for i in \$(seq 1 100); do [ -f '$W/data/staging/$SHELL_ID/slot1/.local/share/opendisc-conformance/marker.txt' ] && exit 0; sleep 0.1; done; exit 1"
wait_for "SAFE TO REMOVE" 1 30 >/dev/null
item C1 "after a clean quit the card holds save/ and meta.toml and no save.tmp/ or save.new/" bash -c "
    g='$M/cardA/saves/$SHELL_ID'; [ -f \"\$g/save/.local/share/opendisc-conformance/marker.txt\" ] && [ -f \"\$g/meta.toml\" ] && [ ! -e \"\$g/save.tmp\" ] && [ ! -e \"\$g/save.new\" ]"
chmod -R u+w "$M/shell"; item G6 "the console never wrote to the disc" bash -c "[ '$(tree_hash "$M/shell")' = '$before' ]"
unplug shell

n=$(count "PLAYING")
plug multi "$KIT/valid/multi-launch"
item G2 "several entries: the reserved platform is skipped, the Linux entry runs though Windows is listed first" wait_for 'PLAYING: Conformance: several launch entries' 1 30
wait_for "SAFE TO REMOVE" 2 30 >/dev/null
unplug multi

plug art "$KIT/valid/with-art"
item G5 "a disc with art: the console is given the fixed art paths" wait_for 'LOADING: Conformance: art \(art .*/art/title.png\)' 1 30
wait_for "SAFE TO REMOVE" 3 30 >/dev/null
# Its save on the card carries the disc's art/icon.png as saves/<id>/icon.png, named in meta.toml.
ART_ID=$(disc_id "$KIT/valid/with-art")
item G5 "a save from a disc with art/icon.png: the card holds icon.png (the same file) and meta.toml names it" bash -c "
    g='$M/cardA/saves/$ART_ID'; [ -f \"\$g/icon.png\" ] && cmp -s \"\$g/icon.png\" '$KIT/valid/with-art/art/icon.png' &&
    grep -q '^icon = \"icon.png\"' \"\$g/meta.toml\""
unplug art

echo "== the Windows game (Zircon's Wine)"
plug win "$KIT/valid/windows-game"
item G3 "the Windows game starts in Wine, not as a Linux program" bash -c "
    for i in \$(seq 1 3000); do grep -qE 'PLAYING: Conformance: Windows game' '$LOG' && exit 0; sleep 0.1; done; exit 1"
say quit
wait_for "SAFE TO REMOVE" 4 60 >/dev/null
unplug win

echo "== memory cards and saves"
# The protocol game with a blank card: it asks for a card at boot (P8) and its saves land there.
PROTO_ID=$(disc_id "$KIT/valid/protocol-game")
plug proto "$KIT/valid/protocol-game"
# One card inserted: the console answers the game's choose_card at once, without a picker.
item P8 "the game's choose_card at boot is answered (the card is chosen)" wait_for 'info: Saves go to memory card "Conformance card \(blank\)"' 1 60
item P2 "ready arrives after the card answer (the game is on)" wait_for 'PLAYING: Conformance: console protocol' 1 30
sleep 2.5
say menu
item P3 "pause is answered (the console shows its menu)" wait_for "PAUSED" 1 10
say resume
item P3 "(resume) resumed" wait_for "RESUMED" 1 10
say quit
wait_for "SAFE TO REMOVE" 5 30 >/dev/null
item P8 "later saves land on the chosen card" bash -c "[ -f '$M/cardA/saves/$PROTO_ID/save/counter.txt' ] && grep -q 'title = ' '$M/cardA/saves/$PROTO_ID/meta.toml'"
unplug proto
unplug cardA

# C2-C4 with the kit's card that holds the shell game's save, after interrupting its writes.
cp -r "$KIT/cards/with-save" "$W/cardS"
mkdir -p "$W/cardS/saves/$SHELL_ID/save.tmp" && echo junk >"$W/cardS/saves/$SHELL_ID/save.tmp/junk"
mkdir -p "$W/cardS/saves/$SHELL_ID/save.new" && echo "counter=99" >"$W/cardS/saves/$SHELL_ID/save.new/counter.txt"
plug cardS "$W/cardS"
sleep 1
plug shell2 "$KIT/valid/shell-linux"
item C2 "the game finds its save on the card and gets it" bash -c "
    for i in \$(seq 1 150); do [ -f '$W/data/staging/$SHELL_ID/slot1/counter.txt' ] && exit 0; sleep 0.1; done; exit 1"
wait_for "SAFE TO REMOVE" 6 30 >/dev/null
g=$M/cardS/saves/$SHELL_ID
item C3 "interrupted writes are repaired, the complete copy kept (save.tmp gone, save.new finished)" bash -c "
    [ ! -e '$g/save.tmp' ] && [ ! -e '$g/save.new' ] && grep -q 'counter=99' '$g/save/counter.txt'"
item C4 "one save per game: the previous one is in history/" bash -c "[ -d '$g/save' ] && [ -n \"\$(ls -A '$g/history' 2>/dev/null)\" ] && [ ! -e '$g/save.bak' ]"
unplug shell2
# Another game is offered no save from this card: it starts from nothing.
n=$(count 'test-game: running .* from 0 s')
plug proto2 "$KIT/valid/protocol-game"
item C2 "(other games) the card's save is not offered to another game (it starts from 0 s)" wait_for 'test-game: running .* from 0 s' $((n + 1)) 60
say quit
wait_for "SAFE TO REMOVE" 7 30 >/dev/null
unplug proto2

say exit
wait $PLAY

echo "== the console protocol, scripted"
GAME=$KIT/valid/protocol-game/game
S=$W/psave
run_game() { "$OD" game run "$GAME" test-game --protocol --save-dir "$S" --windowed "$@"; }
run_game --script 'wait 2.2; pause; expect paused 100ms; wait 1; flush; expect saved 1s; resume; expect resumed; wait 1; reset; expect ready; wait 1.2; quit' >"$W/p1.log" 2>&1
item P1 "the game starts with --game-dir --save-dir --cache-dir --config --control and the protocol env" grep -q 'test-game: running' "$W/p1.log"
item P2 "ready is seen within 10 s of the connection" grep -q '<- ready' "$W/p1.log"
item P3 "pause is acknowledged within 100 ms, resume answered" bash -c "grep -q '<- paused' '$W/p1.log' && grep -q '<- resumed' '$W/p1.log'"
item P4 "flush_saves is answered by saved; the file is complete in the save dir" bash -c "grep -q '<- saved' '$W/p1.log' && [ -s '$S/counter.txt' ] && [ -z \"\$(find '$S' -name '*.tmp')\" ]"
item P5 "reset gives ready again" bash -c "[ \"\$(grep -c '<- ready' '$W/p1.log')\" -ge 2 ]"
item P6 "quit: saved, exited, and the process ends in time" grep -q 'game quit cleanly' "$W/p1.log"
rm -rf "$S"
run_game --script 'wait 1.5; close' >"$W/p7.log" 2>&1
item P7 "the player's end of the socket closed: the game saves and exits" bash -c "grep -q 'game process exited (exit status: 0)' '$W/p7.log' && [ -s '$S/counter.txt' ]"

echo
for id in $SUPPORTED_ITEMS; do
    [ -n "${RESULT[$id]:-}" ] || { echo "FAIL $id was not run"; fails=$((fails + 1)); }
done
if [ $fails = 0 ]; then echo "CONFORMANCE TEST PASS"; else echo "CONFORMANCE TEST: $fails FAILED (log: $LOG)"; fi
[ $fails = 0 ]
