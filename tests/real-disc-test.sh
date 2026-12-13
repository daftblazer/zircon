#!/usr/bin/env bash
# A real game disc image through zircon-ui in headless gamescope: the image goes in as a
# read-only disc, the shell installs it and starts it, and a screenshot is taken every 5 s so a
# person can judge whether the game reached its title. Two inserts: the second must start from
# the install at once. Checked: the game played on both inserts; the rest is for a person to judge.
#
#   tests/real-disc-test.sh <disc image> <shots dir> [seconds to watch, default 120]
#
# The console's data dir is a fresh one in $REAL_DISC_TEST_DIR (default target/real-disc; the
# install lands there, so it needs room for the game). A Windows disc needs ZIRCON_WINE and
# ZIRCON_WINE_PREFIX (a Wine tree and a template prefix made with it; docs/zircon.md).
# Muted; needs udisks2 and headless gamescope.
set -uo pipefail
cd "$(dirname "$0")/.."
IMG=$(realpath -e "${1:?disc image}") || { echo "no disc image at $1" >&2; exit 2; }
SHOTS=$(realpath -m "${2:?shots dir}")
SECS=${3:-120}

cargo build -q --release -p zircon-ui -p zircon-cli || exit 2
export SDL_AUDIO_DRIVER=dummy ZIRCON_TEST_LOOP_ONLY=1 ZIRCON_TEST_LOOP_AS_DISC=1
# A TV-sized display: Windows games ask for their own default fullscreen mode, and Wine offers
# no mode bigger than the screen (Oblivion's 1920x1080 on a 1280x720 display crashes it).
export HEADLESS_SIZE=${HEADLESS_SIZE:-1920x1080}
export COMPOSITOR=${COMPOSITOR:-gamescope}   # as on the console (headless.sh picks cage otherwise)

WD=${REAL_DISC_TEST_DIR:-$PWD/target/real-disc}
mkdir -p "$WD" "$SHOTS"
R=$(mktemp -d -p "$WD" run.XXXXXX)
mkdir -p "$R/data"
touch "$R/data/first-boot-done"   # past the first-boot screens
# SEED_DATA=<dir>: start from a copy of that console data dir (a card, installs, settings).
[ -n "${SEED_DATA:-}" ] && cp -a "$SEED_DATA/." "$R/data/"
LOG=$R/shell.log
# Every loop device of this image, including ones a killed run left behind: a second attached copy
# is a second disc of the same game to the console.
detach_all() {
    local d
    for d in $(losetup -nO NAME,BACK-FILE -l | awk -v f="$IMG" '$2 == f {print $1}'); do
        udisksctl unmount -b "$d" -f --no-user-interaction >/dev/null 2>&1
        udisksctl loop-delete -b "$d" --no-user-interaction >/dev/null 2>&1
    done
}
detach_all
cleanup() {
    detach_all
    pkill -f "$R/" 2>/dev/null
    if [ -n "${KEEP:-}" ]; then echo "kept: $R"; else
        # Save history is read-only btrfs snapshots: writable again first, or rm can't remove them.
        find "$R/data" -path '*/history/*' -prune -type d -exec btrfs property set {} ro false \; 2>/dev/null
        rm -rf "$R"
    fi
}
trap cleanup EXIT

PLUG="run udisksctl loop-setup -f $IMG --read-only --no-user-interaction | sed -n 's/.* as \\(\\/dev\\/loop[0-9]*\\)\\..*/\\1/p' >$R/dev"
# One command per run line: the shell's script splits lines at ';'.
PULL="run udisksctl unmount -b \$(cat $R/dev) -f --no-user-interaction
run udisksctl loop-delete -b \$(cat $R/dev) --no-user-interaction
run rm -f $R/dev"
QUIT="hold back+start 1.3; wait 1
press up; press a; wait 15"

session() { # <prefix> <seconds>
    local shots="" i
    for ((i = 0; i < $2 / 5; i++)); do shots+="wait 5
shot $SHOTS/$1-$(printf %03d $((i * 5 + 5)))s.png
"; done
    timeout $(($2 + 900)) tests/headless.sh target/release/zircon-ui --data-dir "$R/data" \
        --script "wait 4
$PLUG
$shots$QUIT
$PULL
wait 3
exit" >>"$LOG" 2>&1
}

echo "== first insert: install, then play (screenshots every 5 s for $SECS s after the insert)"
t0=$(date +%s)
session first $((SECS + ${INSTALL_SECS:-0}))
echo "   took $(($(date +%s) - t0)) s"
echo "== second insert: starts from the install"
session second "$SECS"
grep -E '"kind":"(Installing|Installed|Playing|Saved|SafeToRemove|Error|Refused)' "$LOG" |
    sed -E 's/^\[[^]]*\] //; s/"done":[0-9]+,//' | cut -c1-200 | uniq -c | head -20
echo "screenshots: $SHOTS"
# The game must have started on both inserts (a disc the console ignores is a failure, not 2x
# screenshots of the insert screen).
n=$(grep -c '"kind":"Playing"' "$LOG")
[ "$n" -ge 2 ] || { echo "FAIL the game played on both inserts ($n Playing)"; grep -E '"kind":"(Log|Problem)"' "$LOG" | cut -c1-200 | head -5; exit 1; }
echo "PASS the game played on both inserts"
