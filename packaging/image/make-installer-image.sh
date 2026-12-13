#!/bin/bash
# Makes the installer stick's disk image: a GPT image to write to a USB stick with dd. Run as
# root where podman holds both images (vm-build.sh installer does it in the build VM).
#
#   make-installer-image.sh <installer image> <system image> <output.img>
#
# The image has two partitions:
#   1  ZIRCONESP      FAT: shim and GRUB (UEFI only), the installer's kernel and initramfs
#   2  ZIRCON-INSTALL  ext4: LiveOS/squashfs.img (the installer's root, started live by dracut's
#                        dmsquash-live) and payload/image (the system image, an OCI folder that
#                        `bootc install to-disk` reads), payload/expected-bytes (for progress)
# One copy of the system image lives on the stick: the OCI folder.
set -euo pipefail
INSTALLER=${1:?usage: $0 <installer image> <system image> <output.img>}
SYSTEM=${2:?usage: $0 <installer image> <system image> <output.img>}
OUT=${3:?usage: $0 <installer image> <system image> <output.img>}
WORK=${WORK:-$(dirname "$OUT")/work}
ESP_MIB=400

need() { command -v "$1" >/dev/null || dnf -y install "$2" >/dev/null; }
need mksquashfs squashfs-tools
need skopeo skopeo
need sgdisk gdisk
need mkfs.vfat dosfstools
need mkfs.ext4 e2fsprogs

rm -rf "$WORK" && mkdir -p "$WORK/data/LiveOS" "$WORK/data/payload" "$WORK/esp" "$WORK/img"
cleanup() {
    umount "$WORK/img" "$WORK/esp" 2>/dev/null || true
    [ -n "${loop:-}" ] && losetup -d "$loop" 2>/dev/null || true
    [ -n "${mnt:-}" ] && podman image umount "$INSTALLER" >/dev/null 2>&1 || true
    rm -rf "$WORK"
}
trap cleanup EXIT

echo "== the installer's root (squashfs)"
mnt=$(podman image mount "$INSTALLER")
kver=$(ls "$mnt/usr/lib/modules")
# Everything but what a live system gets from the kernel; xattrs stay (file capabilities).
mksquashfs "$mnt" "$WORK/data/LiveOS/squashfs.img" -comp zstd -Xcompression-level 15 -b 1M -xattrs -noappend -no-progress >/dev/null
cp "$mnt/usr/lib/modules/$kver/vmlinuz" "$WORK/vmlinuz"
cp "$mnt/usr/lib/modules/$kver/initramfs.img" "$WORK/initramfs.img"
efi=$(echo "$mnt"/usr/lib/efi/grub2/*/EFI/fedora)
shim=$(echo "$mnt"/usr/lib/efi/shim/*/EFI/BOOT)
shimdir=$(echo "$mnt"/usr/lib/efi/shim/*/EFI/fedora)
cp -r "$efi" "$WORK/grub-efi"
# The removable-media shim, and the one that manages Secure Boot keys. Not fbx64.efi, shim's
# fallback: started from the removable path it looks for boot entries to create (there are none
# here), then resets the machine instead of starting GRUB.
mkdir "$WORK/shim-efi"
cp "$shim/BOOTX64.EFI" "$shimdir/mmx64.efi" "$WORK/shim-efi/"
ls "$WORK/grub-efi" "$WORK/shim-efi"

echo "== the system image (OCI folder)"
skopeo copy --dest-compress-format zstd --dest-compress-level 10 \
    "containers-storage:$SYSTEM" "oci:$WORK/data/payload/image:zircon"
podman image inspect --format '{{.Size}}' "$SYSTEM" >"$WORK/data/payload/expected-bytes"

echo "== the disk image"
data_bytes=$(du -sb --apparent-size "$WORK/data" | cut -f1)
data_mib=$(( data_bytes / 1048576 * 103 / 100 + 128 ))
total_mib=$(( 1 + ESP_MIB + data_mib + 2 ))
mkdir -p "$(dirname "$OUT")"
rm -f "$OUT"
truncate -s "${total_mib}M" "$OUT"
sgdisk -o -n "1:1M:+${ESP_MIB}M" -t 1:ef00 -c 1:ZIRCONESP \
    -n "2:0:0" -t 2:8300 -c 2:ZIRCON-INSTALL "$OUT" >/dev/null
loop=$(losetup -fP --show "$OUT")
mkfs.vfat -F 32 -n ZIRCONESP "${loop}p1" >/dev/null
mkfs.ext4 -q -L ZIRCON-INSTALL -m 0 -O ^has_journal "${loop}p2"
mount "${loop}p1" "$WORK/esp"
mkdir -p "$WORK/esp/EFI/BOOT" "$WORK/esp/EFI/fedora"
cp "$WORK/shim-efi/"* "$WORK/esp/EFI/BOOT/"
cp "$WORK/grub-efi/"* "$WORK/esp/EFI/BOOT/"
cp "$WORK/grub-efi/"* "$WORK/esp/EFI/fedora/"
cp "$WORK/vmlinuz" "$WORK/initramfs.img" "$WORK/esp/"
cat >"$WORK/esp/EFI/BOOT/grub.cfg" <<'EOF'
# The installer stick: boot the live installer at once, no menu.
set timeout=0
search --no-floppy --label ZIRCONESP --set=root
linux /vmlinuz root=live:LABEL=ZIRCON-INSTALL rd.live.image rd.live.ram=1 rd.live.overlay.overlayfs=1 rd.live.dir=LiveOS rd.live.squashimg=squashfs.img ro enforcing=0 zircon.installer=1 panic=10 rd.shell=0 rd.emergency=reboot systemd.crash_reboot=1 quiet loglevel=0 systemd.show_status=false rd.systemd.show_status=false vt.global_cursor_default=0 usb-storage.quirks=0bda:9210:u audit=0
initrd /initramfs.img
boot
EOF
cp "$WORK/esp/EFI/BOOT/grub.cfg" "$WORK/esp/EFI/fedora/grub.cfg"
umount "$WORK/esp"
mount "${loop}p2" "$WORK/img"
cp -a "$WORK/data/." "$WORK/img/"
umount "$WORK/img"
losetup -d "$loop"; loop=
echo "installer image: $OUT ($(stat -c %s "$OUT") bytes)"
