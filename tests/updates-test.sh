#!/usr/bin/env bash
# Installing from media (docs/repository-format.md): loose signed .hpkg files in /updates/ on
# folders standing in for update drives (zircon play --media-dir), driven through the text console.
#
# No game runs here, so no display is needed. ~30 s.
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --bin zircon --bin zircon-repo || exit 2
OD=$PWD/target/release/zircon
REPO=$PWD/target/release/zircon-repo
W=$(mktemp -d)
LOG=$W/play.log
fails=0

cleanup() { exec 3>&- 2>/dev/null; [ $fails = 0 ] && rm -rf "$W"; }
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
plug() { cp -r "$W/src/$1" "$W/media/$1"; }
unplug() { rm -rf "$W/media/$1"; sleep 1.5; }
none_since() { [ "$(count "$1")" -eq "$2" ]; }

# ---- media ----
mkdir -p "$W/src" "$W/media" "$W/data" "$W/theme"
"$REPO" keygen --name "Tester" --out "$W/keys" >/dev/null || exit 2
"$REPO" keygen --name "Tester" --out "$W/strangerkeys" >/dev/null || exit 2
theme() { # theme <version>
    rm -rf "$W/theme/night" && cp -r tests/media/update-theme "$W/theme/night"
    sed -i "s/^version = .*/version = \"$1\"/" "$W/theme/night/theme.toml"
}
theme 1.0.0
"$REPO" pack "$W/theme/night" --key "$W/keys/tester.key" -o "$W/src/drive1/updates" >/dev/null || exit 2
theme 1.1.0
"$REPO" pack "$W/theme/night" --key "$W/keys/tester.key" -o "$W/src/drive2/updates" >/dev/null || exit 2
theme 2.0.0
"$REPO" pack "$W/theme/night" --key "$W/strangerkeys/tester.key" -o "$W/src/stranger/updates" >/dev/null || exit 2
theme 3.0.0
"$REPO" pack "$W/theme/night" --key "$W/keys/tester.key" -o "$W/src/tampered/updates" >/dev/null || exit 2
f=$(ls "$W"/src/tampered/updates/*.hpkg)
printf 'X' | dd of="$f" bs=1 seek=2000 conv=notrunc status=none
check "zircon-repo check passes a good package" "$REPO" check "$W/src/drive1/updates"
check "a tampered package fails zircon-repo check" bash -c "! '$REPO' check '$W/src/tampered/updates' >/dev/null 2>&1"

mkfifo "$W/in"
"$OD" play --media-dir "$W/media" --data-dir "$W/data" --quiet-game <"$W/in" >"$LOG" 2>&1 &
exec 3>"$W/in"
wait_for "INSERT SCREEN" || exit 1

echo "== an unknown key asks first; no means nothing is installed"
plug drive1
check "asked to trust it, with its key id" wait_for 'UPDATE QUESTION: Trust updates from "Tester"\? \[Key [0-9A-F]{16}'
say no
sleep 1
check "nothing trusted or installed" bash -c "[ ! -e '$W/data/trusted-keys.toml' ] && [ ! -e '$W/data/themes/night' ]"
unplug drive1

echo "== trusted, then asked once for something new"
plug drive1
check "asked again after reinserting" wait_for 'Trust updates from "Tester"' 2
say yes
check "asked to install the new theme" wait_for 'UPDATE QUESTION: Install from "Tester"\? \[night 1.0.0 \(theme\)'
say yes
check "installed" wait_for 'info: Installed: night 1.0.0 \(theme\)'
check "kept as unproven until used" test -e "$W/data/themes/night/1.0.0/.unproven"
check "the key is stored by name" grep -q 'name = "Tester"' "$W/data/trusted-keys.toml"
n=$(count "UPDATE QUESTION")
unplug drive1
plug drive1
sleep 2
check "reinserted: nothing to ask" none_since "UPDATE QUESTION" "$n"
unplug drive1

echo "== a newer version of something installed updates by itself"
plug drive2
check "updated without a question" wait_for 'info: Updated: night 1.1.0 \(theme\)'
check "no question" none_since "UPDATE QUESTION" "$n"
check "the previous version is kept" test -d "$W/data/themes/night/1.0.0"
unplug drive2

echo "== another key calling itself Tester is blocked and asks, warning"
plug stranger
check "warned about the changed key" wait_for 'Trust updates from "Tester"\?.*WARNING: The key for "Tester" has changed'
say no
sleep 1
check "the stranger's version isn't installed" test ! -e "$W/data/themes/night/2.0.0"
unplug stranger

echo "== a damaged package isn't installed"
plug tampered
check "trusted repo, but the package fails" wait_for 'info: night 3.0.0 \(theme\) couldn.t be installed'
check "nothing left behind" test ! -e "$W/data/themes/night/3.0.0"
unplug tampered

echo "== several versions of one thing in the folder: the newest wins; no index to keep in step"
theme 1.2.0
"$REPO" pack "$W/theme/night" --key "$W/keys/tester.key" -o "$W/src/drive4/updates" >/dev/null || exit 2
theme 1.3.0
"$REPO" pack "$W/theme/night" --key "$W/keys/tester.key" -o "$W/src/drive4/updates" >/dev/null || exit 2
plug drive4
check "the newest of the two installs" wait_for 'info: Updated: night 1.3.0 \(theme\)'
check "the older file is not installed" test ! -e "$W/data/themes/night/1.2.0"
unplug drive4
# Deleting a file removes the package: the same drive without the 1.3.0 file offers nothing newer.
rm -rf "$W/src/drive4/updates/theme-night-1.3.0-any.hpkg"
n=$(count "UPDATE QUESTION|Updated:|Installed:")
plug drive4
sleep 2
check "a deleted package is gone (nothing newer than installed)" none_since "UPDATE QUESTION|Updated:|Installed:" "$n"
unplug drive4

echo "== updates off: media repositories are ignored"
say "updates off"
wait_for "updates: off" || true
check "stored in console.toml" grep -q 'updates = "off"' "$W/data/console.toml"
n=$(count "UPDATE QUESTION|Updated:|Installed:")
theme 4.0.0
"$REPO" pack "$W/theme/night" --key "$W/keys/tester.key" -o "$W/src/drive3/updates" >/dev/null || exit 2
plug drive3
sleep 2
check "nothing happens" none_since "UPDATE QUESTION|Updated:|Installed:" "$n"
unplug drive3

say exit
wait

echo
if [ $fails = 0 ]; then echo "UPDATES TEST: PASS"; else echo "UPDATES TEST: FAIL ($fails), log in $LOG"; exit 1; fi
