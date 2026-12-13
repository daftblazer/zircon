#!/usr/bin/env bash
# Generate target/test-discs/synthetic (its disc.json is opendisc/'s): three short AV1 720x480 (4:3) episodes with
# Japanese + English Opus audio and English subtitles, plus a menu background.
# Usage: tests/make-video-test-disc.sh [seconds per episode, default 40]
set -euo pipefail
cd "$(dirname "$0")/.."
LEN=${1:-40}
export SVT_LOG=1 # errors only
D=target/test-discs/synthetic/ODISC
mkdir -p "$D/STREAM" "$D/ART"
cp opendisc/video/test-discs/synthetic/ODISC/disc.json "$D/disc.json"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

for n in 1 2 3; do
  out="$D/STREAM/ep0$n.mkv"
  [ -f "$out" ] && continue
  {
    for ((s = 0; s < LEN; s += 5)); do
      printf '%d\n00:%02d:%02d,000 --> 00:%02d:%02d,500\nEpisode %d subtitle at %ds\n\n' \
        $((s / 5 + 1)) $((s / 60)) $((s % 60)) $(((s + 4) / 60)) $(((s + 4) % 60)) "$n" "$s"
    done
  } > "$tmp/en.srt"
  ffmpeg -hide_banner -loglevel error -y \
    -f lavfi -i "testsrc2=size=720x480:rate=24000/1001:duration=$LEN" \
    -f lavfi -i "sine=frequency=$((330 * n)):duration=$LEN" \
    -f lavfi -i "sine=frequency=$((660 * n)):duration=$LEN" \
    -i "$tmp/en.srt" \
    -map 0:v -map 1:a -map 2:a -map 3:s \
    -vf "drawtext=text='EPISODE $n  %{pts\\:hms}':fontsize=40:fontcolor=white:box=1:boxcolor=black@0.6:x=(w-tw)/2:y=40,setsar=8/9" \
    -c:v libsvtav1 -preset 10 -crf 40 -g 48 \
    -c:a libopus -b:a 64k -c:s srt \
    -metadata:s:a:0 language=jpn -metadata:s:a:0 title="Japanese" \
    -metadata:s:a:1 language=eng -metadata:s:a:1 title="English" \
    -metadata:s:s:0 language=eng -metadata:s:s:0 title="English" \
    -metadata title="Episode $n" "$out"
  echo "wrote $out"
done

[ -f "$D/ART/top.png" ] || ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "gradients=size=1920x1080:c0=0x1d2b64:c1=0xf8cdda:x0=0:y0=0:x1=1920:y1=1080:duration=1" \
  -frames:v 1 "$D/ART/top.png" && echo "wrote $D/ART/top.png"
