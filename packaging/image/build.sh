#!/usr/bin/env bash
# Builds the Zircon System appliance image (see README.md).
#
#   packaging/image/build.sh                  the OCI image, localhost/zircon:<arch>
#   packaging/image/build.sh raw              also a raw disk image to write to a USB stick or SD card
#   packaging/image/build.sh iso              also an installer ISO (internal storage)
#   packaging/image/build.sh update <repo> [--key <file.key>]
#                                             also a system update: the image saved as an OCI archive
#                                             and signed into the update repository <repo> (e.g.
#                                             /run/media/$USER/UPDATES/updates)
#
# The signature on an update only proves the file arrived intact: any Zircon takes any intact
# update, after asking (and after the update PIN, when the owner set one). Without --key the one
# key in ~/.config/zircon-repo is used, or one is made there the first time.
# ARCH=aarch64 (or x86_64) builds for that CPU; the default is this machine's. Another CPU's image
# builds under qemu-user emulation (binfmt, e.g. qemu-user-static-binfmt), which is much slower.
# Outputs go in output/<arch>/.
#
# Every build gets a new version (VERSION=..., default the build time, UTC): a console only ever
# updates to a newer one. Needs podman. The image builds as you; bootc-image-builder runs through
# sudo and reads the image from root's storage, so it's copied there first.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
ARCH=${ARCH:-$(uname -m)}
case $ARCH in
x86_64) platform=linux/amd64 ;;
aarch64) platform=linux/arm64 ;;
*) echo "ARCH must be x86_64 or aarch64" >&2; exit 2 ;;
esac
# NAME/TARGET: the installer stick's root is the Containerfile's `installer` stage, built as
# localhost/zircon-installer (vm-build.sh installer).
IMAGE=localhost/${NAME:-zircon}:$ARCH
OUT=$HERE/output/$ARCH
BIB=quay.io/centos-bootc/bootc-image-builder:latest
VERSION=${VERSION:-$(date -u +%Y.%-m.%-d.%-H%M)}

# raw and iso run bootc-image-builder as root: ask for the password once, first, so the whole
# build runs unattended, and keep sudo's ticket fresh until the end (the image build and
# bootc-image-builder together take longer than sudo's timeout).
# (vm-build.sh builds them in a VM instead, with no sudo on this machine.)
case ${1:-} in
raw | iso)
    sudo -v
    while sleep 60; do kill -0 $$ 2>/dev/null || exit; sudo -n -v; done 2>/dev/null &
    keepalive=$!
    trap 'kill $keepalive 2>/dev/null' EXIT
    ;;
esac
# Zircon's Wine first, as its own image (a long build the first time, then cached).
WINE=localhost/zircon-wine:$ARCH
case $ARCH in
x86_64) podman build --platform "$platform" -f "$HERE/../wine/Containerfile" -t "$WINE" "$HERE/../wine" ;;
*) podman build --platform "$platform" --target none -f "$HERE/../wine/Containerfile" -t "$WINE" "$HERE/../wine" ;;
esac
podman build --platform "$platform" --build-arg "WINE=$WINE" ${TARGET:+--target "$TARGET"} -f "$HERE/Containerfile" --build-arg "VERSION=$VERSION" -t "$IMAGE" "$ROOT"
echo "built $IMAGE ($ARCH), version $VERSION"

case ${1:-} in
"") exit 0 ;;
raw) type=raw ;;
iso) type=anaconda-iso ;;
update)
    repo=${2:?usage: $0 update <repo> [--key <file.key>]}
    shift 2
    if [[ " $* " != *" --key "* ]]; then
        keys=(~/.config/zircon-repo/*.key)
        if [ ! -e "${keys[0]}" ]; then
            (cd "$ROOT" && cargo build -q --release -p zircon-repo)
            "$ROOT/target/release/zircon-repo" keygen --name zircon
            keys=(~/.config/zircon-repo/*.key)
        elif [ ${#keys[@]} -gt 1 ]; then
            echo "more than one key in ~/.config/zircon-repo: pick one with --key" >&2
            exit 2
        fi
        set -- "$@" --key "${keys[0]}"
    fi
    mkdir -p "$OUT"
    archive=$OUT/zircon-$VERSION-$ARCH.ociarchive
    rm -f "$archive"
    podman save --format oci-archive -o "$archive" "$IMAGE"
    (cd "$ROOT" && cargo build -q --release -p zircon-repo)
    "$ROOT/target/release/zircon-repo" pack "$archive" -o "$repo" "$@"
    rm -f "$archive"
    exit 0
    ;;
*) echo "usage: $0 [raw|iso|update <repo> [--key <file.key>]]" >&2; exit 2 ;;
esac

podman save "$IMAGE" | sudo podman load
mkdir -p "$OUT"
# Host networking: the installer ISO pulls Fedora's anaconda packages, and root podman's bridge
# network has no DNS behind a host firewall.
sudo podman run --rm --privileged --pull=newer --network=host \
    --security-opt label=type:unconfined_t \
    -v "$OUT:/output" \
    -v /var/lib/containers/storage:/var/lib/containers/storage \
    "$BIB" --type "$type" --target-arch "$ARCH" --rootfs btrfs "$IMAGE"
sudo chown -R "$(id -u):$(id -g)" "$OUT"
find "$OUT" -type f \( -name '*.raw' -o -name '*.iso' \) -printf '%p (%s bytes)\n'
