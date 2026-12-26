#!/bin/sh
# Puts the loader entry beside the kernel and makes zircon-sd.img (genimage.cfg).
set -e
BOARD_DIR="$(realpath "$(dirname "$0")")"
cp "$BOARD_DIR"/zircon.conf "$BINARIES_DIR"/
exec support/scripts/genimage.sh -c "$BOARD_DIR"/genimage.cfg
