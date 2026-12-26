#!/bin/sh
# Makes images/boot.img for "fastboot boot": kernel with the device tree behind it, and the initramfs, in memory only.
#   tools/boot-image.sh ZIRCON_OUT [MODEL]
# OpenABL 1.2 takes the tree whose model equals the device model saved in its menu; MODEL sets ours to that.
set -eu
i=$1/images; t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
cp "$i/qcs8550-zircon-rp6.dtb" "$t/dtb"
[ -z "${2:-}" ] || fdtput -t s "$t/dtb" / model "$2"
cat "$i/Image.gz" "$t/dtb" > "$t/kernel"
mkbootimg --header_version 0 --pagesize 4096 --kernel "$t/kernel" --ramdisk "$i/rootfs.cpio.gz" \
	--cmdline "$(sed -n 's/^options  *//p' "$i/zircon.conf")" -o "$i/boot.img"
echo "$i/boot.img"
