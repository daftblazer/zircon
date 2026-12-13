#!/usr/bin/env bash
# The installer stick's test in QEMU: the stick image boots as a USB drive, shows the install
# screens, and is driven with key events only (QMP input-send-event, no SSH keystrokes). It installs
# to a fake SteamOS drive (a second fake drive, laid out like Windows, must stay untouched); then
# the stick is pulled (the console restarts by itself) and the installed system boots from that drive
# and goes through the checks every installed system must pass (tests/qemu-lib.sh).
#
#   tests/qemu-installer-test.sh <zircon-installer.img>
#
# Needs qemu-system-x86_64, OVMF (edk2-ovmf), KVM, ssh, sfdisk, mkfs.ext4, mkfs.vfat, ImageMagick
# (screenshots). Run dir: QEMU_TEST_DIR (default target/qemu-installer-test; put it on a big drive,
# the fake drives are sparse but the install writes ~10 GB), pictures in <run dir>/shots.
# Prints "QEMU INSTALLER TEST: PASS" or FAIL lines. Looks inside the installer over SSH with a
# throwaway key passed as a systemd credential (reading logs only), see packaging/image/README.md.
set -euo pipefail
STICK=$(realpath "${1:?usage: $0 <zircon-installer.img>}")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WD=${QEMU_TEST_DIR:-$ROOT/target/qemu-installer-test}
HOLD=${HOLD_SECONDS:-2.6}
. "$ROOT/tests/qemu-lib.sh"

rm -rf "$WD" && mkdir -p "$WD/shots"
cp "$OVMF_VARS" "$WD/vars.fd"
ssh-keygen -q -t ed25519 -N '' -f "$WD/key"

# ---- two fake internal drives ----
MIB=1048576
# fake_ext4 <file> <start MiB> <size MiB> <label>: a filesystem inside a partition (no root needed).
fake_ext4() { local f=$1 start=$2 size=$3 label=$4
    mkfs.ext4 -q -F -L "$label" -E "offset=$((start * MIB))" "$f" "${size}M" >/dev/null 2>&1; }
SIZE=40G
# A: SteamOS layout (partition names as the Steam Deck's images have them).
A=$WD/disk-a.raw
truncate -s $SIZE "$A"
sfdisk -q "$A" >/dev/null <<EOF
label: gpt
start=1MiB size=64MiB type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B name="esp"
size=32MiB type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B name="efi-A"
size=32MiB type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B name="efi-B"
size=128MiB type=0FC63DAF-8483-4772-8E79-3D69D8477DE4 name="rootfs-A"
size=128MiB type=0FC63DAF-8483-4772-8E79-3D69D8477DE4 name="rootfs-B"
size=64MiB type=0FC63DAF-8483-4772-8E79-3D69D8477DE4 name="var-A"
size=64MiB type=0FC63DAF-8483-4772-8E79-3D69D8477DE4 name="var-B"
type=0FC63DAF-8483-4772-8E79-3D69D8477DE4 name="home"
EOF
# start offsets (MiB) of the partitions: 1, 65, 97, 129, 257, 385, 449, 513
fake_ext4 "$A" 129 128 rootfs
fake_ext4 "$A" 257 128 rootfs
fake_ext4 "$A" 385 64 var
fake_ext4 "$A" 449 64 var
fake_ext4 "$A" 513 1024 home
# B: Windows layout (EFI system, Microsoft reserved, an NTFS-typed "Basic data partition").
B=$WD/disk-b.raw
truncate -s $SIZE "$B"
sfdisk -q "$B" >/dev/null <<EOF
label: gpt
start=1MiB size=100MiB type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B name="EFI system partition"
size=16MiB type=E3C9E316-0B5C-4DB8-817D-F92DF00215AE name="Microsoft reserved partition"
type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7 name="Basic data partition"
EOF
b_before=$(head -c $((2 * MIB)) "$B" | sha256sum)

SYS_DEVICES=(-drive "if=none,id=da,file=$A,format=raw" -device virtio-blk-pci,drive=da,serial=fakesteamos
    -drive "if=none,id=db,file=$B,format=raw" -device virtio-blk-pci,drive=db,serial=fakewindows)

# ---- keys: QMP key events, down and up ----
key() { # <qcode> down|up
    local d=true; [ "$2" = up ] && d=false
    qmp "{\"execute\":\"input-send-event\",\"arguments\":{\"events\":[{\"type\":\"key\",\"data\":{\"down\":$d,\"key\":{\"type\":\"qcode\",\"data\":\"$1\"}}}]}}"
}
tap() { key "$1" down; sleep 0.15; key "$1" up; sleep 0.5; }
hold() { key "$1" down; sleep "$2"; key "$1" up; sleep 0.5; }
# The installer console's last screen state: the "Installer" line of the shell's log.
last_installer() { slog | grep '"kind":"Installer"' | tail -1 | sed 's/^[^{]*//'; }
phase_is() { last_installer | grep -q "\"phase\":\"$1\""; }
wait_phase() { # <phase> <seconds>
    local t=$(($(date +%s) + $2))
    while [ "$(date +%s)" -lt "$t" ]; do phase_is "$1" && return 0; sleep 3; done
    return 1
}

echo "== boot the installer stick (USB), two fake internal drives"
# A copy of the stick, writable as a real one is: the installer writes its log to it.
cp --reflink=auto "$STICK" "$WD/stick.img"
# shellcheck disable=SC2046
qemu-system-x86_64 $(qemu_common) "${SYS_DEVICES[@]}" -device virtio-vga -display none \
    -drive "if=none,id=stick,file=$WD/stick.img,format=raw" \
    -device usb-storage,drive=stick,id=stickdev,bootindex=0 \
    -drive "if=none,id=bd,media=cdrom,readonly=on" -device ide-cd,drive=bd \
    $(ssh_credentials) \
    -qmp "unix:$WD/qmp.sock,server=on,wait=off" &
qpid=$!
trap 'kill $qpid 2>/dev/null || true' EXIT
sleep 1
series stick 60
t0=$(date +%s)
until vm true 2>/dev/null; do
    [ $(($(date +%s) - t0)) -gt 300 ] && { fail "no SSH into the installer after 300 s"; break; }
    sleep 5
done
vm test -e /usr/lib/zircon/installer && ok "the installer image is running" || fail "this is not the installer image"
wait_phase choose 120 && ok "the install screen lists drives" || fail "no install screen"
sleep 3
shot 01-choose
last_installer >"$WD/choose.json"
paths=$(python3 -I -c 'import json,sys; print(" ".join(d["path"] for d in json.load(open(sys.argv[1]))["drives"]))' "$WD/choose.json" 2>/dev/null || echo "?")
[ "$paths" = "/dev/vda /dev/vdb" ] && ok "listed exactly the two internal drives ($paths), not the stick" ||
    fail "drive list is '$paths' (want /dev/vda /dev/vdb)"
python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))["drives"]; print([x["contents"] for x in d])' "$WD/choose.json" >"$WD/contents.txt" 2>&1 || true
[ "$(cat "$WD/contents.txt")" = "['SteamOS', 'Windows']" ] && ok "told them apart: $(cat "$WD/contents.txt")" ||
    fail "what's on the drives: $(cat "$WD/contents.txt")"

echo "== choose the SteamOS drive, confirm by holding A"
series steps 6   # pictures across the step change: the screen must never go black between steps
tap ret
sleep 1
shot 02-confirm
phase_is installing && fail "installing started before the confirmation"
# A short press must not start it.
hold ret 0.6
sleep 2
phase_is installing && fail "a short press started the install" || ok "a short press of A does not start the install"
shot 03-short-press
# Holding A: half way, then all the way.
key ret down
sleep 1.1
shot 04-hold-half
sleep "$(python3 -c "print(max(0, $HOLD - 1.1))")"
key ret up
wait_phase installing 60 && ok "holding A for $HOLD s starts the install" || fail "the install did not start"
shot 05-installing

t0=$(date +%s)
while ! phase_is done && ! phase_is failed; do
    [ $(($(date +%s) - t0)) -gt 3000 ] && { fail "the install took more than 3000 s"; break; }
    sleep 30
    shot "install-$(($(date +%s) - t0))s"
    last_installer | grep -o '"stage":"[a-z]*","percent":[0-9a-z]*' | tail -1
done
if phase_is done; then
    ok "installed in $(($(date +%s) - t0)) s"
else
    fail "the install did not finish: $(last_installer | cut -c1-300)"
    vm 'journalctl -u "zircon-install-system@*" --no-pager | tail -30' >"$WD/install-journal.txt" 2>&1 || true
    shot failed
fi
vm 'journalctl -u "zircon-install-system@*" --no-pager' >"$WD/install-journal.txt" 2>&1 || true
sleep 3
shot 06-done
if ! phase_is done; then
    echo "logs + screenshots: $WD"
    echo "QEMU INSTALLER TEST: FAIL ($fails)"
    exit 1
fi

echo "== pull the stick: the console restarts by itself, from the installed drive"
series restart 90
qmp '{"execute":"device_del","arguments":{"id":"stickdev"}}'
# The log the installer left on the stick's first partition (it starts 1 MiB in).
if mcopy -n -i "$WD/stick.img@@1M" ::zircon-installer.log "$WD/installer-stick.log" 2>/dev/null &&
    grep -q "== system log" "$WD/installer-stick.log" && grep -q "zircon-session" "$WD/installer-stick.log"; then
    ok "the installer wrote its log to the stick ($(wc -l <"$WD/installer-stick.log") lines)"
else
    fail "no installer log on the stick"
fi
t0=$(date +%s)
until vm 'test ! -e /usr/lib/zircon/installer' 2>/dev/null; do
    [ $(($(date +%s) - t0)) -gt 400 ] && { fail "no restart into the installed system after the stick was pulled"; break; }
    sleep 5
done
vm 'test ! -e /usr/lib/zircon/installer' 2>/dev/null &&
    ok "restarted into the installed system with the stick pulled ($(($(date +%s) - t0)) s)"
b_after=$(head -c $((2 * MIB)) "$B" | sha256sum)
[ "$b_before" = "$b_after" ] && ok "the other drive's partition table is untouched" || fail "the other drive was changed"

post_install_checks
# bootc must say the target is the image name system updates keep that name for
python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["spec"]["image"]["image"])' "$WD/bootc-status.json" >"$WD/target.txt" 2>&1 || true
grep -qx "localhost/zircon:x86_64" "$WD/target.txt" && ok "bootc's target image is localhost/zircon:x86_64" ||
    fail "bootc's target image is '$(cat "$WD/target.txt")'"
grep -q "sda\|vda" "$WD/lsblk.txt" && ok "installed system seen from inside: $(grep -c . "$WD/lsblk.txt") lsblk lines"

series off 14
qmp '{"execute":"system_powerdown"}' 2>/dev/null || true
sleep 16
# A step change is the pane's content changing, never a black screen (2026-12-11: the overlay
# window, cleared to black, covered the screen during every animation).
black=0 n=0
for f in "$WD"/shots/steps-*.p*; do
    [ -e "$f" ] || continue
    n=$((n + 1))
    [ "$(magick "$f" -format '%[fx:mean<0.004]' info: 2>/dev/null)" = 1 ] && black=$((black + 1))
done
if [ "$n" -ge 5 ] && [ "$black" = 0 ]; then ok "no black picture between the install steps ($n pictures)"; else fail "$black of $n pictures between the install steps are black"; fi
no_text stick "the installer stick's start"
no_text restart "the restart into the installed system"
no_text off "switching off" 1   # the machine is off within a second or two
echo "logs + screenshots: $WD"
[ $fails = 0 ] && echo "QEMU INSTALLER TEST: PASS" || { echo "QEMU INSTALLER TEST: FAIL ($fails)"; exit 1; }
