#!/usr/bin/env bash
# Runs the protocol test game (conformance kit, tests/test-kit.sh) in headless gamescope, pauses it, shows the overlay probe on top and takes
# a gamescope screenshot: one PNG per mode in $1 (default: ./overlay-shots).
set -euo pipefail
cd "$(dirname "$0")/../.."
OUT=$(realpath -m "${1:-overlay-shots}")
mkdir -p "$OUT"
cargo build -q --release --bin zircon
. tests/discs.sh
kit_init
cc -O2 -Wall -o "$OUT/overlay-probe" tests/proto/overlay-probe.c $(pkg-config --cflags --libs sdl3 x11)

for mode in ${MODES:-plain external xlib}; do
    gamescope --backend headless -W 1280 -H 720 -w 1280 -h 720 -- bash -c "
        target/release/zircon game run '$KIT/valid/protocol-game/game' test-game --protocol \
            --save-dir '$OUT/save' --quiet-game --script 'wait 2; pause; expect paused 100ms; wait 4; resume; wait 1; quit' &
        sleep 2.5
        '$OUT/overlay-probe' $mode 3 &
        sleep 2
        gamescopectl screenshot '$OUT/$mode.png'
        sleep 0.2
        gamescopectl focus_info > '$OUT/$mode-focus.txt' 2>&1 || true
        wait
    " >"$OUT/$mode.log" 2>&1 || true
    echo "$mode: $OUT/$mode.png"
done
