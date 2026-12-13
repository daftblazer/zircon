#!/usr/bin/env bash
# The appliance's install test in QEMU (stage 5's exit test): the installer ISO installs to an
# empty virtual drive by itself; the installed system boots to the insert screen and has its
# Wine; a test disc image put in the virtual BD drive installs and plays.
#
#   tests/qemu-install-test.sh <install.iso> <disc.img> [play-seconds]
#
# Needs qemu-system-x86_64 (qemu-desktop), OVMF (edk2-ovmf), KVM, ssh. Run dir: QEMU_TEST_DIR
# (default target/qemu-test), screenshots in it. Prints "QEMU INSTALL TEST: PASS" or FAIL lines.
# Looks inside the VM over SSH (a throwaway key passed as a systemd credential), see
# packaging/image/README.md "Testing it".
# QEMU_VENUS=1: the installed system gets a Vulkan GPU (virtio-gpu Venus on this machine's GPU,
# drawn off screen); the test checks the console finds it. gamescope still falls back to cage
# there: virtio-gpu can't scan out Venus buffers.
set -euo pipefail
ISO=$(realpath "${1:?usage: $0 <install.iso> <disc.img> [play-seconds]}")
DISC=$(realpath "${2:?usage: $0 <install.iso> <disc.img> [play-seconds]}")
PLAY=${3:-90}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WD=${QEMU_TEST_DIR:-$ROOT/target/qemu-test}
. "$ROOT/tests/qemu-lib.sh"

rm -rf "$WD" && mkdir -p "$WD/shots"
cp "$OVMF_VARS" "$WD/vars.fd"
qemu-img create -q -f qcow2 "$WD/disk.qcow2" 64G
ssh-keygen -q -t ed25519 -N '' -f "$WD/key"
SYS_DEVICES=(-drive "if=none,id=sys,file=$WD/disk.qcow2,format=qcow2" -device nvme,drive=sys,serial=zircon)

echo "== install from the ISO (unattended; QEMU exits when the installer reboots)"
t0=$(date +%s)
timeout 3600 qemu-system-x86_64 $(qemu_common) "${SYS_DEVICES[@]}" -device virtio-vga -display none -no-reboot \
    -drive "if=none,id=iso,file=$ISO,media=cdrom,readonly=on" -device ide-cd,drive=iso,bootindex=0 \
    -qmp "unix:$WD/qmp.sock,server=on,wait=off" &
qpid=$!
while kill -0 $qpid 2>/dev/null; do sleep 30; shot "install-$(($(date +%s) - t0))s" 2>/dev/null || true; done
wait $qpid && ok "installer finished in $(($(date +%s) - t0)) s" || fail "installer (QEMU exit $?)"

echo "== boot the installed system (empty BD drive, SSH for checks)"
boot_installed
post_install_checks

echo "== insert the test disc; install, then play for $PLAY s"
qmp "{\"execute\":\"blockdev-change-medium\",\"arguments\":{\"id\":\"bdrive\",\"filename\":\"$DISC\",\"format\":\"raw\",\"read-only-mode\":\"read-only\"}}"
t0=$(date +%s)
playing=
while [ $(($(date +%s) - t0)) -lt 1200 ]; do
    if slog | grep -q '"kind":"Playing"'; then playing=1; break; fi
    sleep 10
    shot "disc-$(($(date +%s) - t0))s"
done
[ -n "$playing" ] && ok "Playing after $(($(date +%s) - t0)) s" || fail "never Playing (1200 s)"
if [ -n "$playing" ]; then
    for i in $(seq 1 $((PLAY / 10))); do sleep 10; shot "play-$((i * 10))s"; done
fi
slog >"$WD/session.log" 2>&1 || true
events
{ grep -E '"kind":"(Error|Refused)' "$WD/session.log" || true; } | cut -c1-200 | head -5

echo "== remote debugging: the console user switches it on with a key, the key logs in, then off"
# The real path: the key in the console's run folder, request-debug as the console user (polkit),
# the root helper in zircon-debug@.service. Root SSH (this test's own) stops working once it's on.
ssh-keygen -q -t ed25519 -N '' -C debug-test -f "$WD/dkey" <<<y >/dev/null
dvm() { ssh -q -i "$WD/dkey" -p "$PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o ConnectTimeout=5 zircon@127.0.0.1 "$@"; }
vm "install -o zircon -m 600 /dev/stdin /run/zircon/debug-key.pub" <"$WD/dkey.pub"
vm 'runuser -u zircon -- /usr/libexec/zircon/request-debug enable' >"$WD/debug-enable.log" 2>&1 &&
    ok "the console user can switch debugging on (polkit + root helper)" ||
    fail "switching on failed: $(tail -3 "$WD/debug-enable.log"; vm 'journalctl -b -u zircon-debug@enable.service -n 5 --no-pager' 2>&1)"
vm 'systemctl is-enabled sshd.service' 2>/dev/null | grep -qx enabled && ok "sshd enabled while debugging is on" || fail "sshd not enabled"
# This test's sshd was already running; a console's isn't, so its sshd starts with the drop-in.
vm 'systemctl reload-or-restart sshd.service' 2>/dev/null || true
sleep 3
dvm 'journalctl -b -n 1 --no-pager >/dev/null && id -nG' >"$WD/debug-login.txt" 2>&1 &&
    ok "the debug key logs in as zircon and can read the journal" || fail "debug key login: $(head -3 "$WD/debug-login.txt")"
vm true 2>/dev/null && fail "root can still log in over SSH while debugging is on" || ok "no root login while debugging is on"
dvm '/usr/libexec/zircon/request-debug disable' >/dev/null 2>&1 || true   # ends this very session
sleep 5
dvm true 2>/dev/null && fail "the debug key still logs in after switching off" || ok "switched off: the key no longer logs in"
series off 14
qmp '{"execute":"system_powerdown"}' 2>/dev/null || true
sleep 20
no_text boot "the installed system's start"
no_text off "switching off" 1   # the machine is off within a second or two

echo "logs + screenshots: $WD"
[ $fails = 0 ] && echo "QEMU INSTALL TEST: PASS" || { echo "QEMU INSTALL TEST: FAIL ($fails)"; exit 1; }
