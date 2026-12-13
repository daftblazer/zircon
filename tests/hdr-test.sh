#!/usr/bin/env bash
# HDR video on an SDR screen: an HDR10 (HEVC, PQ, BT.2020) video disc plays tone-mapped, looking
# like the SDR picture it was made from, in the player kit every video core shares.
#
# Makes SMPTE bars as SDR, converts them to HDR10 with zscale (SDR white at 203 nits, BT.2408),
# plays that disc in zircon-video in headless cage and compares the frame with the SDR
# original. Unhandled PQ would show a washed-out grey picture. Needs ffmpeg (libx265, zscale),
# python-pillow, cage, grim. ~15 s.
set -uo pipefail
cd "$(dirname "$0")/.."
cargo build -q --release -p zircon-video || exit 2
MAKER=$(tests/test-kit.sh --maker) || exit 2
W=$(mktemp -d)
fails=0
# Standalone cores keep resume points under XDG_STATE_HOME: a fresh one per run.
export XDG_STATE_HOME=$W/state
trap '[ $fails = 0 ] && rm -rf "$W"' EXIT
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }

BARS="smptehdbars=size=1280x720:rate=24:duration=8"
mkdir -p "$W/mkv"
ffmpeg -hide_banner -loglevel error -y -f lavfi -i "$BARS" -frames:v 1 "$W/sdr.png" || exit 2
ffmpeg -hide_banner -loglevel error -y -f lavfi -i "$BARS" \
    -vf "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv,zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt2020:t=smpte2084:m=bt2020nc:r=tv:npl=203,format=yuv420p10le" \
    -c:v libx265 -preset ultrafast -crf 18 \
    -x265-params "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:hdr10=1:max-cll=1000,400:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)" \
    -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc "$W/mkv/01-hdr.mkv" || exit 2
"$MAKER" new-video --title "HDR Test" --from "$W/mkv" "$W/disc" >/dev/null || exit 2

echo "== an HDR10 disc on an SDR screen"
timeout 40 tests/headless.sh \
    target/release/zircon-video --script "wait 2; ok; wait 3; capture $W/hdr.png; wait 0.5; quit" \
    "$W/disc" >"$W/run.log" 2>&1
check "it plays and a frame is captured" test -s "$W/hdr.png"

# Mean absolute difference per channel over regions of the bars, 0-255.
compare() { python3 -I - "$W/sdr.png" "$W/hdr.png" "$@" <<'EOF'
import sys
from PIL import Image, ImageChops, ImageStat
a, b = (Image.open(p).convert("RGB") for p in sys.argv[1:3])
box = tuple(int(v) for v in sys.argv[3:7])
d = ImageStat.Stat(ImageChops.difference(a.crop(box), b.crop(box))).mean
print(max(d))
EOF
}
close() { local d; d=$(compare "${@:2}") || return 1; echo "  ($1: off by $(printf %.0f "$d") of 255)"; python3 -I -c "exit(0 if $d < 25 else 1)"; }
check "the colour bars look like the SDR original" close "colour bars" 160 0 1126 420
check "the grey ramp looks like the SDR original" close "ramp" 298 480 1126 540
# Tone-mapping keeps some headroom for highlights (white comes out near 88%); PQ shown as if it
# were SDR would put this white at about 58%.
bright() { python3 -I -c "from PIL import Image, ImageStat; im=Image.open('$W/hdr.png').convert('L'); m=ImageStat.Stat(im.crop((380,560,630,710))).mean[0]; print(f'  (white: {m:.0f} of 255)'); exit(0 if m > 200 else 1)"; }
check "white is bright, not PQ's grey" bright
check "black is black" close "black" 170 560 360 710

echo
if [ $fails = 0 ]; then echo "HDR TEST: PASS"; else echo "HDR TEST: FAIL ($fails), files in $W"; exit 1; fi
