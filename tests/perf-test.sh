#!/usr/bin/env bash
# The performance overlay's readings over a real game: vkcube from a test cart in headless
# gamescope, the Full level set in the game's saved dock settings before it starts (no gamepad
# needed). Checks that the frame rate comes live from gamescope, that the system readings are
# there, that the blur under the panes is asked for, and (with GStreamer and PipeWire) that the
# bar is drawn: OUTDIR/bar.png. Not checked: the blur itself and the bar over the game's picture
# (gamescope's headless screenshots leave overlay windows out, its stream leaves the game out).
#
#   tests/perf-test.sh OUTDIR       keeps the logs there
#
# Needs vkcube, xprop, gamescope. Muted. Last line: `PERF TEST: PASS` or `PERF TEST: N FAILED`.
set -uo pipefail
OUT=$(realpath -m "${1:?usage: tests/perf-test.sh OUTDIR}")
cd "$(dirname "$0")/.."
cargo build -q --release -p zircon-ui -p zircon-input || exit 2
. tests/discs.sh
for tool in vkcube xprop gamescope; do
    command -v "$tool" >/dev/null || { echo "$tool is not installed"; exit 2; }
done
if [ -z "${ZIRCON_IN_HEADLESS:-}" ]; then
    # -e: Steam integration, as the session runs it.
    export HEADLESS_GAMESCOPE_ARGS="-e" gamescope_backend_virtual_connector_strategy=SingleApplication
fi
in_headless "$0" "$@"
kit_init

W=$OUT
rm -rf "$W"
mkdir -p "$W/src"
src=$(mktemp -d "$W/game.XXXXXX")
cp tests/media/dock/dock-game "$src/"
"$MAKER" new-game "$W/src/cart" --title "Perf Look" \
    --launch "platform=linux-x86_64,exec=dock-game" --from "$src" >/dev/null || exit 2
rm -rf "$src"
ID=$(disc_id "$W/src/cart")
cleanup() { pkill -x dock-game 2>/dev/null; pkill -x vkcube 2>/dev/null; }
# The input service tells the shell which game runs (its saved settings follow from that). It is
# told to read no pad at all: an id no device has.
export SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT=0xdead/0xbeef
SOCK=$(mktemp -u /tmp/hl-perf.XXXXXX)
export ZIRCON_INPUT_SOCKET=$SOCK ZIRCON_INPUT_STATE=$W/state
timeout 300 target/release/zircon-input >"$W/service.log" 2>&1 &
SERVICE=$!
trap 'cleanup; kill $SERVICE 2>/dev/null; rm -f "$SOCK"' EXIT
for _ in $(seq 50); do grep -q "zircon-input: ready" "$W/service.log" && break; sleep 0.1; done

fails=0
check() { # NAME COMMAND...
    local name=$1
    shift
    if "$@" >/dev/null 2>&1; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}
D=$W/run
mkdir -p "$D/media" "$D/data"
touch "$D/data/first-boot-done"
printf '{"%s":{"perf":3}}\n' "$ID" >"$D/data/dock.json"
# A picture of the bar: gamescope's PipeWire stream carries the overlay window (over black: the
# stream leaves a game without a Steam id out), which its screenshots do not.
cat >"$D/atoms.sh" <<STEP
xprop -root GAMESCOPE_BLUR_MODE GAMESCOPE_BLUR_RADIUS >$D/atoms.txt 2>&1
xprop -name "Zircon overlay" _NET_WM_WINDOW_OPACITY >>$D/atoms.txt 2>&1
command -v gst-launch-1.0 >/dev/null && command -v pw-dump >/dev/null || exit 0
# Steam's mark on the game's window puts the game in the stream too, so the picture shows whether
# the overlay is see-through. vkcube comes and goes (dock-game): mark it whenever it is there.
xprop -root -f GAMESCOPECTRL_BASELAYER_APPID 32c -set GAMESCOPECTRL_BASELAYER_APPID 769
(for _ in \$(seq 60); do xprop -name vkcube -f STEAM_GAME 32c -set STEAM_GAME 769 2>/dev/null; sleep 0.2; done) &
sleep 1.5
node=\$(pw-dump | python3 -c 'import json, sys
for o in json.load(sys.stdin):
    p = (o.get("info") or {}).get("props") or {}
    if p.get("node.name") == "gamescope" and "Video" in str(p.get("media.class")):
        print(o["id"])' | tail -1)
[ -n "\$node" ] && timeout 15 gst-launch-1.0 -q pipewiresrc path=\$node num-buffers=12 ! videoconvert ! \\
    pngenc ! multifilesink location=$D/stream-%02d.png >$D/stream.log 2>&1
STEP
ZIRCON_PERF_LOG=1 DOCK_GAME_LOG=$D/game.log timeout 90 target/release/zircon-ui \
    --media-dir "$D/media" --data-dir "$D/data" --script "
wait 4
run cp -r $W/src/cart $D/media/cart; wait 14
run sh $D/atoms.sh
act quit; wait 4
exit" >"$D/shell.log" 2>&1
cleanup
L=$D/shell.log
# vkcube runs at the display's 60 Hz: the rate read from gamescope must be near it.
fps_near_60() { grep -o "perf: fps Some([0-9.]*)" "$L" | tail -n +3 | sed 's/.*(\(.*\))/\1/' |
    awk '{ n++; if ($1 > 50 && $1 < 70) ok++ } END { exit !(n >= 5 && ok >= n * 0.8) }'; }
check "readings arrive about twice a second" test "$(grep -c "perf: fps" "$L")" -ge 10
check "the frame rate comes from gamescope and is near 60" fps_near_60
check "1 % low and the frame time are read" grep -q "low1 Some(.*ms Some(" "$L"
SIZE=${HEADLESS_SIZE:-1280x720}
check "the output size comes with the timing" grep -q "output Some((${SIZE%x*}, ${SIZE#*x}))" "$L"
check "the game's render size is read" grep -q "render Some((" "$L"
check "processor load and every thread" grep -Eq "cpu Some\([0-9.]+\).* threads ([2-9]|[0-9]{2,}) " "$L"
check "memory in use" grep -q "mem Some((" "$L"
# With nothing to draw the overlay window is no layer at all (opacity 0); with the bar up it is one.
check "the overlay is a layer while the bar is up (full opacity)" grep -q "_NET_WM_WINDOW_OPACITY.*= 4294967295" "$D/atoms.txt"
check "blur under the panes is asked for (GAMESCOPE_BLUR_MODE 1)" grep -q "GAMESCOPE_BLUR_MODE.*= 1" "$D/atoms.txt"
if [ -s "$D/stream-11.png" ]; then
    magick "$D/stream-11.png" -alpha off "$W/bar.png" 2>/dev/null || cp "$D/stream-11.png" "$W/bar.png"
    rm -f "$D"/stream-*.png
    # The Full bar is drawn across the top: its text makes that strip brighter than nothing would.
    bar_drawn() { [ "$(magick "$W/bar.png" -gravity north -crop 100%x15%+0+0 -format '%[fx:mean>0.02]' info:)" = 1 ]; }
    check "the bar is drawn in the overlay window (picture: $W/bar.png)" bar_drawn
    # Under the bar the game must show: an overlay that is not see-through is a black sheet over it.
    game_shows() { [ "$(magick "$W/bar.png" -gravity south -crop 100%x70%+0+0 -format '%[fx:mean>0.02]' info:)" = 1 ]; }
    check "the game shows through the overlay" game_shows
else
    echo "note no picture of the bar: gst-launch-1.0 with pipewiresrc, pw-dump or gamescope's stream is missing"
fi
echo "note graphics card readings on this machine: $(grep -o "gpu [A-Za-z0-9(.)]* temp [A-Za-z0-9(.)]* vram [A-Za-z0-9(., )]*) mem\|gpu None temp None vram None" "$L" | tail -1)"
[ $fails = 0 ] && echo "PERF TEST: PASS" || echo "PERF TEST: $fails FAILED"
[ -z "${ZIRCON_STATUS_FILE:-}" ] || echo $fails >"$ZIRCON_STATUS_FILE"
exit $fails
