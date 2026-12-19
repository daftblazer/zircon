#!/usr/bin/env bash
# Makes a UDF disc image of a folder (a game folder ready to burn), without root: mkudffs
# formats a sparse file, udisks attaches and mounts it as a loop device, the folder is copied in.
#
#   tools/make-udf-image.sh <folder> <image> [label]
#
# Needs mkudffs (udftools; MKUDFFS=<path> for one not in PATH) and udisks2. The image is UDF 2.01:
# Linux writes UDF only up to 2.01 (BD-R burns use 2.50; the console reads both).
set -euo pipefail
src=${1:?folder}
img=${2:?image}
label=${3:-$(basename "$src" | tr -c 'A-Za-z0-9_\n' _ | cut -c1-30)}
MKUDFFS=${MKUDFFS:-mkudffs}
command -v "$MKUDFFS" >/dev/null || { echo "mkudffs not found (install udftools or set MKUDFFS)" >&2; exit 2; }
ud() { udisksctl "$@" --no-user-interaction; }

# Content plus 3% and 64 MB for UDF's own structures, in 2 KiB blocks.
bytes=$(du -sb --apparent-size "$src" | cut -f1)
blocks=$(((bytes + bytes / 33 + 64 * 1024 * 1024) / 2048))
rm -f "$img"
truncate -s $((blocks * 2048)) "$img"
"$MKUDFFS" --media-type=hd --udfrev=0x0201 --blocksize=2048 --label="$label" \
    --uid="$(id -u)" --gid="$(id -g)" "$img" "$blocks" >/dev/null

dev=$(ud loop-setup -f "$img" | sed -n 's/.* as \(\/dev\/loop[0-9]*\)\.$/\1/p')
[ -n "$dev" ] || { echo "loop-setup failed" >&2; exit 1; }
cleanup() { ud unmount -b "$dev" >/dev/null 2>&1 || true; ud loop-delete -b "$dev" >/dev/null 2>&1 || true; }
trap cleanup EXIT
mnt=
for ((i = 0; i < 50 && ${#mnt} == 0; i++)); do
    mnt=$(ud mount -b "$dev" 2>/dev/null | sed -n 's/^Mounted .* at \(.*\)$/\1/p') ||
        mnt=$(findmnt -n -o TARGET "$dev" | head -1)
    [ -n "$mnt" ] || sleep 0.2
done
[ -n "$mnt" ] || { echo "can't mount $dev" >&2; exit 1; }
cp -r --no-preserve=ownership "$src"/. "$mnt"/
sync -f "$mnt"
echo "$img: $(du -sh --apparent-size "$src" | cut -f1) in UDF ($label)"
