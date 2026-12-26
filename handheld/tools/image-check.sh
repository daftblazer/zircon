#!/bin/bash
# Checks a built zircon-sd.img before it is written to a card.
#   tools/image-check.sh [ZIRCON_OUT]
# Prints PASS/FAIL per check and a count; exits 1 on any FAIL.
set -u
here=$(cd "$(dirname "$0")/.." && pwd); out=${1:-${ZIRCON_OUT:-$here/build}}
img=$out/images/zircon-sd.img config=$(ls "$out"/build/linux-[0-9]*/.config 2>/dev/null | head -1)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
pass=0 fail=0
check() { local what=$1; shift; if "$@" >/dev/null 2>&1; then echo "PASS  $what"; pass=$((pass+1)); else echo "FAIL  $what"; fail=$((fail+1)); fi; }
on() { grep -qx "CONFIG_$1=y" "$config"; }
off() { [ -s "$config" ] && ! grep -q "^CONFIG_$1=" "$config"; }
export MTOOLS_SKIP_CHECK=1

check "image exists" test -s "$img"
[ $fail = 0 ] || { echo "image-check: 0 passed, 1 failed, everything else not run"; exit 1; }
sfdisk -d "$img" > "$tmp/table" 2>/dev/null
start() { sed -n "s/.*start= *\([0-9]*\),.*name=\"$1\".*/\1/p" "$tmp/table"; }
check "partition table is GPT" grep -q '^label: gpt' "$tmp/table"
check "exactly the partitions zircon-boot and zircon-log" test "$(grep -oE 'name="[^"]*"' "$tmp/table" | tr '\n' ' ')" = 'name="zircon-boot" name="zircon-log" '
boot=$img@@$(( $(start zircon-boot) * 512 )) log=$img@@$(( $(start zircon-log) * 512 ))
mcopy -s -n -i "$boot" ::/ "$tmp/boot/" 2>/dev/null || { mkdir -p "$tmp/boot"; mcopy -s -n -i "$boot" '::/*' "$tmp/boot/" 2>/dev/null; }
check "log partition is a readable, empty FAT" test -z "$(mdir -b -i "$log" ::/ 2>&1)"
b=$tmp/boot e=$tmp/boot/loader/entries/zircon.conf
check "loader entry is there" test -s "$e"
key() { sed -n "s/^$1  *//p" "$e"; }
check "entry is for aa64" test "$(key architecture)" = aa64
for k in linux initrd devicetree; do check "entry's $k file is on the card" test -s "$b$(key $k)"; done
check "nothing else that boots or updates the loader" test -z "$(find "$b" \( -ipath '*openabl*' -o -iname '*.elf' -o -iname '*.efi' -o -ipath "$b/kernel*" -o -ipath '*extlinux*' -o -iname 'boot.img' \) -print)"
check "exactly one loader entry" test "$(ls "$b/loader/entries" | wc -l)" = 1
gzip -dc "$b$(key linux)" > "$tmp/Image" 2>/dev/null
check "kernel is an arm64 image with an EFI stub" sh -c "[ \"\$(head -c2 $tmp/Image)\" = MZ ] && [ \"\$(dd if=$tmp/Image bs=1 skip=56 count=4 2>/dev/null)\" = 'ARMd' ]"
check "kernel is the one that was built with this config" cmp "$out/images/Image.gz" "$b$(key linux)"
check "command line keeps EFI variables out of reach" grep -qw efi=noruntime "$e"
dtc -q -I dtb -O dts -o "$tmp/dts" "$b$(key devicetree)" 2>/dev/null
status() { fdtget "$b$(key devicetree)" "$1" status 2>/dev/null; }
node() { fdtget "$b$(key devicetree)" /__symbols__ "$1" 2>/dev/null || grep -oE "$2" "$tmp/dts" | head -1; }
check "device tree is the RP6's" test "$(fdtget "$b$(key devicetree)" / model)" = "Retroid Pocket 6"
check "device tree: internal storage on" sh -c "awk '/ufs(hc)?@1d84000 \{/{f=1} f&&/status/{print;exit}' $tmp/dts | grep -q okay"
check "device tree: panel there" grep -q '"vtdr6130,rp6"' "$tmp/dts"
gzip -dc "$b$(key initrd)" 2>/dev/null | (mkdir -p "$tmp/root" && cd "$tmp/root" && cpio -idm --quiet --no-absolute-filenames 2>/dev/null)
check "startup program is there, for arm64" sh -c "readelf -h $tmp/root/usr/bin/zircon-init | grep -q AArch64 && [ \"\$(readlink $tmp/root/init)\" = usr/bin/zircon-init ]"
missing=$(readelf -d "$tmp/root/usr/bin/zircon-init" 2>/dev/null | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p' | while read -r l; do find "$tmp/root" -name "$l" | grep -q . || echo "$l"; done)
check "its libraries are there ${missing}" test -z "$missing"
check "mount points are there" test -d "$tmp/root/dev" -a -d "$tmp/root/proc" -a -d "$tmp/root/sys" -a -d "$tmp/root/log" -a -d "$tmp/root/game" -a -d "$tmp/root/saves"
check "a shell, and timeout for the USB link" sh -c "[ -L $tmp/root/bin/sh ] && [ -L $tmp/root/usr/bin/timeout ]"
check "device tree: USB port is a device" sh -c "awk '/usb@a600000 \{/{f=1} f&&/dr_mode/{print;exit}' $tmp/dts | grep -q peripheral"
check "device tree: crash log area" grep -q 'compatible = "ramoops"' "$tmp/dts"
check "audio DSP firmware" sh -c "[ -s $tmp/root/lib/firmware/qcom/sm8550/retroidpocket/rp6/adsp.mbn ] && [ -s $tmp/root/lib/firmware/qcom/sm8550/retroidpocket/rp6/adsp_dtb.mbn ]"
check "sound: speaker tuning and topology" sh -c "[ -s $tmp/root/lib/firmware/qcom/sm8550/retroidpocket/rp6/aw883xx_acf.bin ] && [ -s $tmp/root/lib/firmware/qcom/sm8550/AYN-Odin2-tplg.bin ]"
check "sound service" sh -c "[ -x $tmp/root/usr/bin/pipewire ] && [ -x $tmp/root/usr/bin/wireplumber ] && [ -s $tmp/root/usr/share/alsa/ucm2/conf.d/sm8550/HiFi.conf ] && [ -L $tmp/root/etc/alsa/conf.d/99-pipewire-default.conf ]"
check "gamepad is known as one" grep -q ID_INPUT_JOYSTICK "$tmp/root/etc/udev/rules.d/71-zircon-pad.rules"
check "gamescope" sh -c "[ -x $tmp/root/usr/bin/gamescope ] && [ -x $tmp/root/usr/bin/Xwayland ] && [ -d $tmp/root/usr/share/X11/xkb/rules ]"
check "graphics firmware" sh -c "[ -s $tmp/root/lib/firmware/qcom/a740_sqe.fw ] && [ -s $tmp/root/lib/firmware/qcom/gmu_gen70200.bin ] && [ -s $tmp/root/lib/firmware/qcom/sm8550/a740_zap.mbn ]"
check "Vulkan driver" sh -c "[ -s $tmp/root/usr/lib/libvulkan_freedreno.so ] && ls $tmp/root/usr/share/vulkan/icd.d/*freedreno* "
check "no build machine paths in the startup program" sh -c "! grep -aqE '/home/|/mnt/' $tmp/root/usr/bin/zircon-init"
for o in CHR_DEV_SG BLK_DEV_BSG SCSI_UFS_BSG BLK_DEV_NVME USB_STORAGE EFIVAR_FS EFI_VARS_PSTORE QCOM_QSEECOM QCOM_QSEECOM_UEFISECAPP MODULES; do check "kernel without $o" off $o; done
for o in EFI_STUB DEVTMPFS MMC_SDHCI_MSM VFAT_FS DRM_MSM_DPU DRM_MSM_DSI_7NM_PHY DRM_PANEL_VISIONOX_VTDR6130_COG BACKLIGHT_PWM SM_DISPCC_8550 USB_CONFIGFS_ACM QCOM_Q6V5_PAS BATTERY_QCOM_BATTMGR PSTORE_RAM NVMEM_REBOOT_MODE KEXEC_FILE INPUT_PM8941_PWRKEY QCOM_TSENS; do check "kernel with $o" on $o; done
check "the kernel refuses changes outside Zircon's own partitions" sh -c "grep -aq 'zircon: refused to change' $tmp/Image"
lost=$(grep '^CONFIG_' "$here/external/board/rp6/linux.defconfig" | while IFS= read -r l; do grep -qxF "$l" "$config" || echo "$l"; done)
check "every saved kernel option is in the build ${lost}" test -z "$lost"
echo "image-check: $pass passed, $fail failed, 0 skipped"
[ $fail = 0 ]
