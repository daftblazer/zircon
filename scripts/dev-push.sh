#!/bin/bash
# Builds Zircon's own programs and puts them in use on a console that has remote debugging on,
# without building an image: about a minute instead of an image, an update and a restart.
#
#   scripts/dev-push.sh [user@]HOST [PROGRAM...]
#
# PROGRAM is any of zircon-ui, zircon, zircon-input, zircon-video (default: zircon-ui zircon).
# The programs are built in the image's own build environment (podman), so they link against
# the console's libraries; the build cache is in $ZIRCON_DEV_CACHE (default
# ~/.cache/zircon-dev-build). On the console they replace the system's programs until remote
# debugging is switched off or a system update is installed (see docs/zircon.md, "Remote
# debugging"); the session restarts, so a running game is stopped.
#
#   scripts/dev-push.sh HOST --clear      back to the system's own programs
#
# ZIRCON_DEV_SSH_OPTS: extra ssh options (for example -o UserKnownHostsFile=...).
set -euo pipefail

usage() { sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
[ $# -ge 1 ] || usage
host=$1; shift
case "$host" in -*) usage ;; *@*) ;; *) host="zircon@$host" ;; esac
repo=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck disable=SC2206
ssh=(ssh -o BatchMode=yes -o ConnectTimeout=10 ${ZIRCON_DEV_SSH_OPTS:-} "$host")

if [ "${1:-}" = "--clear" ]; then
    "${ssh[@]}" 'sudo zircon debug clear && sudo systemctl restart zircon-input.service zircon-session.service'
    exit 0
fi

[ $# -gt 0 ] || set -- zircon-ui zircon
pkgs=(); files=()
for prog in "$@"; do
    case "$prog" in
        zircon-ui|zircon-input|zircon-video) pkgs+=(-p "$prog") ;;
        zircon) pkgs+=(-p zircon-cli) ;;
        *) echo "unknown program: $prog" >&2; usage ;;
    esac
    files+=("$prog")
done

cache=${ZIRCON_DEV_CACHE:-$HOME/.cache/zircon-dev-build}
mkdir -p "$cache"
env_image=localhost/zircon-build-env
echo "== build environment"
podman build -q --target build-env -t "$env_image" -f "$repo/packaging/image/Containerfile" \
    "$repo/packaging/image/files-installer" >/dev/null
echo "== building ${files[*]}"
podman run --rm -v "$repo:/src:ro" -v "$cache:/cache" -w /src \
    -e CARGO_TARGET_DIR=/cache/target -e CARGO_HOME=/cache/cargo "$env_image" \
    cargo build --release --locked "${pkgs[@]}"

echo "== pushing to $host"
tmp=/tmp/zircon-dev-push
"${ssh[@]}" "rm -rf $tmp && mkdir -p $tmp"
(cd "$cache/target/release" && tar -cf - "${files[@]}") | "${ssh[@]}" "tar -xf - -C $tmp"
restart=zircon-session.service
case " ${files[*]} " in *" zircon-input "*) restart="zircon-input.service $restart" ;; esac
"${ssh[@]}" "sudo zircon debug push $(printf "$tmp/%s " "${files[@]}") && rm -rf $tmp && sudo systemctl restart $restart"
echo "== in use on $host"
