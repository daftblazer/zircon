#!/usr/bin/env bash
# Runs the shell inside a nested gamescope window, the way it runs in SteamOS Game Mode.
# Folders under $MEDIA act as inserted drives (copy discs/cards in and out); set MEDIA=
# (empty) to use real drives through udisks2 instead.
#
#   scripts/dev-gamescope.sh                 1280x720, media folder ~/zircon-media
#   PLAYERS=/path/a:/path/b scripts/dev-gamescope.sh      also look for player programs in these folders
#   W=1920 H=1080 scripts/dev-gamescope.sh -- <command>   any command instead
set -euo pipefail
cd "$(dirname "$0")/.."
W=${W:-1280}
H=${H:-720}
if [ "${1:-}" = "--" ]; then
    shift
    exec gamescope -W "$W" -H "$H" -w "$W" -h "$H" -- "$@"
fi
cargo build -q --release -p zircon-ui
MEDIA=${MEDIA-$HOME/zircon-media}
args=()
IFS=: read -ra extra <<<"${PLAYERS:-}"
for d in "${extra[@]}"; do [ -n "$d" ] && args+=(--players "$d"); done
if [ -n "$MEDIA" ]; then mkdir -p "$MEDIA"; args+=(--media-dir "$MEDIA"); echo "media folder: $MEDIA"; fi
exec gamescope -W "$W" -H "$H" -w "$W" -h "$H" -- target/release/zircon-ui "${args[@]}"
