#!/usr/bin/env bash
# The test media Zircon's checks use: opendisc-maker (built from opendisc/ into
# target/opendisc) and the conformance kit it makes (opendisc/conformance/make.sh).
#
#   tests/test-kit.sh --maker   prints the path of the built opendisc-maker
#   tests/test-kit.sh           prints the kit folder (valid/, invalid/, cards/), making it once
#
# ZIRCON_KIT=<dir>   where the kit lives (default: target/kit); reused while it is newer than
#                      opendisc/conformance
# The protocol game is built with the host's C compiler and SDL3 development files; without
# them the kit has no valid/protocol-game and checks that need it fail.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --offline --manifest-path opendisc/Cargo.toml -p opendisc-maker \
    --target-dir target/opendisc >&2
MAKER=$PWD/target/opendisc/release/opendisc-maker
if [ "${1:-}" = --maker ]; then echo "$MAKER"; exit 0; fi

KIT=${ZIRCON_KIT:-$PWD/target/kit}
STAMP=$KIT/.made
if [ ! -e "$STAMP" ] || [ -n "$(find opendisc/conformance opendisc/crates -newer "$STAMP" -type f -print -quit)" ]; then
    rm -rf "$KIT"
    OPENDISC_MAKER=$MAKER bash opendisc/conformance/make.sh "$KIT" >&2
    touch "$STAMP"
fi
if [ -f "$KIT/SKIPPED" ]; then echo "kit parts skipped:" >&2; cat "$KIT/SKIPPED" >&2; fi
echo "$KIT"
