#!/usr/bin/env bash
# Zircon discs built by Spindle (Disc Type: Zircon), played by zircon-video.
#
# - ODV 1.0: a two-episode project with Spindle's "show" template (main menu, episodes,
#   setup, pop-ups), plus a menu intro, fades and a timeout, built with the normal Build into
#   a folder and an ISO: a valid ODV 1.0 disc (AV1 + FLAC, empty `requires`), and the core
#   plays the intro, shows the menu, flashes the pressed button, plays, opens the pop-up, and
#   runs the timeout.
# - Custom: the same project with the profile set to Custom: titles copied as they are
#   (H.264 + AAC), except one set to Re-encode Video (AV1); `requires` lists them, no profile.
#
#   tests/spindle-export-test.sh [shots-dir]
#
# Needs Spindle KDE built (SPINDLE=<path to its binary>),
# ffmpeg (libx264, libsvtav1, flac), python-pillow, cage, grim. ~2 min.
set -uo pipefail
cd "$(dirname "$0")/.."
SPINDLE=${SPINDLE:-spindle}
command -v "$SPINDLE" >/dev/null || { echo "Spindle isn't built: $SPINDLE"; exit 2; }
cargo build -q --release -p zircon-video || exit 2
MAKER=$(tests/test-kit.sh --maker) || exit 2
W=$(mktemp -d)
SHOTS=$(realpath -m "${1:-$W/shots}")
mkdir -p "$SHOTS"
fails=0
# Standalone cores keep resume points under XDG_STATE_HOME: a fresh one per run.
export XDG_STATE_HOME=$W/state
trap '[ $fails = 0 ] && rm -rf "$W"' EXIT
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
differ() { python3 -I -c "from PIL import Image, ImageChops, ImageStat; a=Image.open('$SHOTS/$1').convert('L').crop(($3,$4,$5,$6)); b=Image.open('$SHOTS/$2').convert('L').crop(($3,$4,$5,$6)); exit(0 if ImageStat.Stat(ImageChops.difference(a,b)).mean[0] > 4 else 1)"; }
codecs() { ffprobe -v error -show_entries stream=codec_name -of csv=p=0 "$1" | tr '\n' ' '; }
export -f codecs

echo "== a Spindle project as an Zircon disc (ODV 1.0)"
for n in 1 2; do
    ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=size=1920x1080:rate=24000/1001:duration=20" \
        -f lavfi -i "sine=frequency=$((330 * n)):duration=20" -f lavfi -i "sine=frequency=$((660 * n)):duration=20" \
        -map 0:v -map 1:a -map 2:a -vf "drawtext=text='EPISODE $n %{pts\\:hms}':fontsize=80:fontcolor=white:box=1:boxcolor=black@0.6:x=(w-tw)/2:y=100" \
        -c:v libx264 -preset veryfast -crf 23 -pix_fmt yuv420p -c:a aac \
        -metadata:s:a:0 language=jpn -metadata:s:a:1 language=eng "$W/ep$n.mkv" || exit 2
done
ffmpeg -hide_banner -loglevel error -y -f lavfi -i "color=c=0x802040:size=1920x1080:rate=24000/1001:duration=2" \
    -vf "drawtext=text='INTRO':fontsize=200:fontcolor=white:x=(w-tw)/2:y=(h-th)/2" -c:v libx264 -pix_fmt yuv420p "$W/intro.mkv" || exit 2
"$SPINDLE" --new-project "$W/show.spindle" "$W/ep1.mkv" "$W/ep2.mkv" "$W/intro.mkv" >/dev/null || exit 2
# The intro clip is an asset, not a title.
python3 -I - "$W/show.spindle" <<'EOF' || exit 2
import json, sys
p = json.load(open(sys.argv[1]))
intro = next(a for a in p["assets"] if a["path"].endswith("intro.mkv"))
p["titles"] = [t for t in p["titles"] if t["asset"] != intro["id"]]
json.dump(p, open(sys.argv[1], "w"), indent=2)
EOF
"$SPINDLE" --apply-template show - "$W/show.spindle" >/dev/null || exit 2
python3 -I - "$W/show.spindle" <<'EOF' || exit 2
import json, sys
p = json.load(open(sys.argv[1]))
intro = next(a for a in p["assets"] if a["path"].endswith("intro.mkv"))
p["disc"].update(name="ODU_TEST", quality="Fast", kind="Zircon", odv_profile="Standard", odv_audio="Flac", video_bitrate=6000)
main = p["menus"][0]
main.update(intro=intro["id"], fade_in=0.4, fade_out=0.4, timeout={"seconds": 5, "action": "PlayAll"})
json.dump(p, open(sys.argv[1], "w"), indent=2)
EOF
"$SPINDLE" --build "$W/show.spindle" "$W/out" >"$W/build.log" 2>&1
check "Build makes an Zircon folder" test -f "$W/out/ODISC/disc.json"
check "the disc id is kept in the project" grep -q '"zircon_id"' "$W/show.spindle"
"$MAKER" check --standard "$W/out" >"$W/check.log" 2>&1
check "opendisc-maker: valid, and a standard disc" grep -q "a standard disc" "$W/check.log"
check "titles are AV1 + FLAC (both audio languages)" bash -c "[ \"\$(codecs '$W/out/ODISC/STREAM/t1.mkv')\" = 'av1 flac flac ' ]"
check "disc.json: ODV 1.0, intro, fades, timeout, pop-ups" python3 -I -c "
import json; d=json.load(open('$W/out/ODISC/disc.json'))
assert d['profile'] == 'ODV 1.0' and not d.get('requires')
m = d['scenes'][d['top_menu']]
assert m['intro'] == 'MENU/m1-intro.mkv' and m['fade_in'] == 0.4 and m['fade_out'] == 0.4
assert m['timeout']['seconds'] == 5 and m['timeout']['actions'] == [{'play': {'title': 'all'}}]
assert d['popup'] and d['scenes'][d['popup']]['overlay']"
"$SPINDLE" --build "$W/show.spindle" "$W/odu.iso" >"$W/iso.log" 2>&1
check "Build makes an ISO too (UDF, with /ODISC/disc.json)" bash -c "
    [ -s '$W/odu.iso' ] && python3 -I -c \"import sys; d=open('$W/odu.iso','rb').read(); sys.exit(0 if b'disc.json' in d and b'ODISC' in d else 1)\""

echo "== played by zircon-video"
timeout 90 tests/headless.sh target/release/zircon-video \
    --script "wait 0.8; capture $SHOTS/0-intro.png; wait 2.5; capture $SHOTS/1-menu.png; down; wait 0.6; capture $SHOTS/2-focus.png; up; wait 0.6; ok; wait 0.08; capture $SHOTS/3-activated.png; wait 4; capture $SHOTS/4-play.png; popup; wait 1.5; capture $SHOTS/5-popup.png; popup; wait 1; top; wait 7; capture $SHOTS/6-after-timeout.png; wait 0.5; quit" \
    "$W/out" >"$W/play.log" 2>&1
check "the intro plays first" grep -q "zircon-video: intro MENU/m1-intro.mkv" "$W/play.log"
check "the intro is on screen" differ 0-intro.png 1-menu.png 0 0 1280 720
check "then the menu; down moves the focus" differ 1-menu.png 2-focus.png 80 370 470 530
check "OK flashes the button's active state" differ 1-menu.png 3-activated.png 80 370 470 460
check "OK on Play All plays" grep -q "play all at" "$W/play.log"
check "the episode is on screen" differ 1-menu.png 4-play.png 0 0 1280 720
check "the pop-up opens over the video" differ 4-play.png 5-popup.png 300 560 1000 660
check "nothing pressed for 5 s on the menu: its timeout plays all" bash -c "[ \$(grep -c 'play all at' '$W/play.log') -ge 2 ]"

echo "== the Custom profile copies streams"
python3 -I - "$W/show.spindle" <<'EOF' || exit 2
import json, sys
p = json.load(open(sys.argv[1]))
p["disc"]["odv_profile"] = "Custom"
p["titles"][1]["reencode"] = True
json.dump(p, open(sys.argv[1], "w"), indent=2)
EOF
"$SPINDLE" --build "$W/show.spindle" "$W/custom" >"$W/custom.log" 2>&1
check "Build makes it" test -f "$W/custom/ODISC/disc.json"
check "episode 1 is copied (H.264 and AAC); episode 2, set to re-encode, is AV1" bash -c "
    [ \"\$(codecs '$W/custom/ODISC/STREAM/t1.mkv')\" = 'h264 aac aac ' ] && codecs '$W/custom/ODISC/STREAM/t2.mkv' | grep -q '^av1 '"
check "disc.json: no profile; requires lists h264 and aac" python3 -I -c "
import json; d=json.load(open('$W/custom/ODISC/disc.json'))
assert 'profile' not in d and set(d['requires']) >= {'codec:h264', 'codec:aac'}, d.get('requires')"
"$MAKER" check "$W/custom" >"$W/custom-check.log" 2>&1
check "opendisc-maker: valid" grep -q " 0 errors" "$W/custom-check.log"

echo
if [ $fails = 0 ]; then echo "SPINDLE EXPORT TEST: PASS"; else echo "SPINDLE EXPORT TEST: FAIL ($fails), files in $W"; exit 1; fi
