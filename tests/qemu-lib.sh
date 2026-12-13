#!/usr/bin/env bash
# Shared by tests/qemu-install-test.sh and tests/qemu-installer-test.sh (source it): QEMU
# helpers (QMP, screenshots, SSH into the guest through a systemd-credential key) and the checks of
# an installed Zircon system, so both install paths are held to the same result.
#
# The caller sets WD (run dir), SYS_DEVICES (an array: the QEMU arguments of the drive the system
# is installed on) and may set OVMF_CODE, OVMF_VARS, PORT, QEMU_VENUS. It gets `fails`, `fail`, `ok`,
# `qmp`, `shot`, `vm`, `slog`, `waitlog`, `boot_installed` and `post_install_checks`.

OVMF_CODE=${OVMF_CODE:-/usr/share/edk2/x64/OVMF_CODE.4m.fd}
OVMF_VARS=${OVMF_VARS:-/usr/share/edk2/x64/OVMF_VARS.4m.fd}
PORT=${SSH_PORT:-2229}
fails=0
fail() { echo "FAIL: $*"; fails=$((fails + 1)); }
ok() { echo "ok: $*"; }

# The machine: UEFI firmware, a USB keyboard, the serial log. The caller adds the drives.
qemu_common() {
    echo -machine q35,accel=kvm -cpu host -smp 4 -m 8G
    echo -drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE"
    echo -drive "if=pflash,format=raw,file=$WD/vars.fd"
    echo -device qemu-xhci -device usb-kbd
    echo -serial "file:$WD/serial.log"
}

qmp() { # <json command> ...: one QMP session per call
    python3 -I - "$WD/qmp.sock" "$@" <<'EOF'
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); f = s.makefile("rw")
def send(o):
    f.write(json.dumps(o) + "\n"); f.flush()
    while True:
        r = json.loads(f.readline())
        if "return" in r or "error" in r: return r
f.readline(); send({"execute": "qmp_capabilities"})
for c in sys.argv[2:]:
    r = send(json.loads(c))
    if "error" in r: print(r["error"]["desc"], file=sys.stderr); sys.exit(1)
EOF
}
shot() { qmp "{\"execute\":\"screendump\",\"arguments\":{\"filename\":\"$WD/shots/$1.ppm\"}}" &&
    { command -v magick >/dev/null && magick "$WD/shots/$1.ppm" "$WD/shots/$1.png" && rm "$WD/shots/$1.ppm"; } || true; }

# Nothing but the firmware's picture, black and the console may ever be on the screen: no boot
# text, no status lines, no login prompt.
series() { # <name> <seconds>: a picture every half second from now on, in the background
    (
        end=$(($(date +%s) + $2)) i=0
        while [ "$(date +%s)" -lt "$end" ]; do
            shot "$(printf '%s-%03d' "$1" $i)" 2>/dev/null
            i=$((i + 1))
            sleep 0.4
        done
    ) &
}
# The kernel's text console writes in VGA grey (#aaaaaa) on black from the left edge; the UI has no
# such grey in bulk. (QEMU's own "Display output is not active." while the machine resets is the
# same grey, but in the middle of the screen: not the guest's.)
no_text() { # <series name> <what it shows> [fewest pictures, default 10]
    local f n x bad=0 count=0
    for f in "$WD/shots/$1"-*.png; do
        [ -e "$f" ] || continue
        count=$((count + 1))
        n=$(magick "$f" -alpha off -fill black +opaque '#aaaaaa' -fill white -opaque '#aaaaaa' \
            -format '%[fx:int(mean*w*h)]' info: 2>/dev/null || echo 0)
        [ "${n:-0}" -gt 150 ] || continue
        x=$(magick "$f" -alpha off -fill black +opaque '#aaaaaa' -format '%@' info: 2>/dev/null | sed 's/^[^+]*+\([0-9]*\)+.*/\1/')
        [ "${x:-0}" -lt 60 ] && { bad=$((bad + 1)); echo "   text in $f ($n px)"; }
    done
    if [ "$count" -lt "${3:-10}" ]; then fail "only $count pictures of $2"
    elif [ "$bad" -gt 0 ]; then fail "text on the screen during $2 ($bad of $count pictures)"
    else ok "no text on the screen during $2 ($count pictures)"; fi
}

vm() { ssh -q -i "$WD/key" -p "$PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o ConnectTimeout=5 root@127.0.0.1 "$@"; }

# The test's SSH key goes in as a systemd credential (never baked into an image): a unit copies
# it to root's authorized_keys and sshd starts. Prints the QEMU arguments.
ssh_credentials() {
    local key unit dropin
    key=$(base64 -w0 "$WD/key.pub")
    unit=$(printf '[Unit]\nDescription=test key\n[Service]\nType=oneshot\nExecStart=/bin/sh -c "mkdir -p /root/.ssh && cp /run/credentials/@system/ssh.authorized_keys.root /root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys"\n' | base64 -w0)
    dropin=$(printf '[Unit]\nWants=testkey.service sshd.service\n' | base64 -w0)
    echo -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$PORT-:22" -device virtio-net-pci,netdev=n0
    echo -smbios "type=11,value=io.systemd.credential.binary:ssh.authorized_keys.root=$key"
    echo -smbios "type=11,value=io.systemd.credential.binary:systemd.unit-dropin.multi-user.target=$dropin"
    echo -smbios "type=11,value=io.systemd.credential.binary:systemd.extra-unit.testkey.service=$unit"
}

# The session runs in zircon's login session, so its output is in the journal under its uid.
SINCE=  # journal time to read from ("" = this boot)
# Always status 0: under pipefail, "slog | grep -q" would otherwise count ssh's SIGPIPE (grep -q
# stops reading at the first match) as no match.
slog() { vm "journalctl -b -o cat _UID=\$(id -u zircon) --no-pager ${SINCE:+--since '$SINCE'}" 2>/dev/null || true; }
events() { slog | grep -o '"kind":"[A-Za-z]*"' | sort | uniq -c; }
waitlog() { # <regex> <seconds>
    local t=$(($(date +%s) + $2))
    while [ "$(date +%s)" -lt $t ]; do slog | grep -qE "$1" && return 0; sleep 5; done
    return 1
}

# Boots the installed system (SYS_DEVICES, an empty BD drive, SSH for checks) and waits for SSH.
# Sets `qpid`. Extra QEMU arguments may be passed.
boot_installed() {
    local gpu render
    if [ "${QEMU_VENUS:-}" = 1 ]; then
        render=${QEMU_RENDER_NODE:-$(ls /dev/dri/renderD* | head -1)}
        gpu=(-device virtio-vga-gl,hostmem=4G,blob=true,venus=true
            -display "egl-headless,rendernode=$render"
            -object memory-backend-memfd,id=mem1,size=8G,share=on -machine memory-backend=mem1)
    else
        gpu=(-device virtio-vga -display none)
    fi
    # shellcheck disable=SC2046
    qemu-system-x86_64 $(qemu_common) "${SYS_DEVICES[@]}" "${gpu[@]}" "$@" \
        -drive "if=none,id=bd,media=cdrom,readonly=on" -device ide-cd,drive=bd,id=bdrive \
        $(ssh_credentials) \
        -qmp "unix:$WD/qmp.sock,server=on,wait=off" &
    qpid=$!
    trap 'kill $qpid 2>/dev/null || true' EXIT
    sleep 1
    series boot 60
    local t0
    t0=$(date +%s)
    until vm true 2>/dev/null; do
        [ $(($(date +%s) - t0)) -gt 300 ] && { fail "no SSH after 300 s"; break; }
        sleep 5
    done
}

# What an installed system must be, whichever way it got installed: the session runs and shows the
# first-boot screens, then the insert screen; the system drive is btrfs; Zircon's Wine and its template prefix are there;
# bootc knows what is booted (and system updates can `bootc switch` from it); the boot check
# passed. Leaves `wine.txt`, `lsblk.txt`, `session-boot.log` in $WD.
post_install_checks() {
    for _ in $(seq 60); do vm systemctl is-active -q zircon-session && break; sleep 2; done
    vm systemctl is-active -q zircon-session && ok "session running" || fail "session not running"
    if [ "${QEMU_VENUS:-}" = 1 ]; then
        # gamescope finds the host GPU through Venus, but virtio-gpu's KMS can't scan out its buffers
        # ("Cannot import FB to DRM"), so it aborts and the session falls back to cage, as on any GPU
        # gamescope can't drive. What this mode checks is that the guest has real Vulkan.
        slog | grep -q "selecting physical device 'Virtio-GPU Venus" &&
            ok "Venus: the console sees the host GPU through Vulkan" ||
            fail "Venus: no Venus Vulkan device in the VM ($(slog | grep -m1 'physical device' || echo no Vulkan line))"
    fi
    waitlog '"kind":"FirstBoot"' 120 && ok "first boot: the first-boot screen" || fail "no first-boot screen"
    shot first-boot
    # The first-boot steps are driven with a controller on hardware;
    # here: mark them done and restart, as after finishing them.
    SINCE=$(vm "date '+%F %T'")
    vm 'runuser -u zircon -- touch /var/home/zircon/.local/share/zircon/first-boot-done && systemctl restart zircon-session'
    sleep 5
    waitlog '"kind":"InsertScreen"' 120 && ok "insert screen" || fail "no insert screen"
    slog | grep -q '"kind":"FirstBoot"' && fail "first-boot screen shown again" || ok "no first-boot screen after it was done"
    sleep 5
    shot insert-screen
    slog >"$WD/session-boot.log" 2>&1 || true
    vm lsblk -o NAME,SIZE,FSTYPE,LABEL,MOUNTPOINTS >"$WD/lsblk.txt" 2>&1 || true
    vm 'ls /usr/lib/zircon/wine/bin/wine /usr/lib/zircon/wine/versions.toml /usr/lib/zircon/wine-prefix/system.reg' >"$WD/wine.txt" 2>&1 || true
    # The system drive is btrfs, like a normal Fedora install: internal saves get real snapshots.
    local fs
    fs=$(vm findmnt -no FSTYPE /sysroot 2>/dev/null | head -1)
    [ "$fs" = btrfs ] && ok "system drive is btrfs" || fail "system drive is ${fs:-unknown}, not btrfs"
    vm findmnt -no FSTYPE /var 2>/dev/null | grep -qx btrfs && ok "/var is on btrfs" || fail "/var is not on btrfs"
    vm 'runuser -u zircon -- test -r /dev/ntsync -a -w /dev/ntsync' && ok "/dev/ntsync usable by the console user" ||
        fail "/dev/ntsync missing or not usable by the console user ($(vm 'ls -l /dev/ntsync' 2>&1))"
    for f in wine/bin/wine wine/versions.toml wine-prefix/system.reg; do grep -qx "/usr/lib/zircon/$f" "$WD/wine.txt" && ok "image has $f" || fail "image lacks $f"; done
    # System updates (`zircon system stage` runs `bootc switch`, `boot-check` reads `bootc status`)
    # need a booted deployment bootc knows, and the boot check must not have failed.
    vm bootc status --json >"$WD/bootc-status.json" 2>"$WD/bootc-status.err" || true
    python3 -I - "$WD/bootc-status.json" >"$WD/bootc-status.txt" 2>&1 <<'EOF' && ok "bootc status: booted deployment ($(cat "$WD/bootc-status.txt"))" || fail "bootc status: $(cat "$WD/bootc-status.txt" "$WD/bootc-status.err" 2>&1 | head -3)"
import json, sys
st = json.load(open(sys.argv[1]))
b = st["status"].get("booted")
assert b and b["image"]["imageDigest"].startswith("sha256:"), "no booted image digest"
assert st["status"].get("type") == "bootcHost", "not a bootc host"
print(b["image"]["image"]["image"])
EOF
    vm systemctl is-failed -q zircon-boot-check.service && fail "zircon-boot-check.service failed" ||
        ok "zircon-boot-check.service did not fail ($(vm systemctl show -p ActiveState,Result zircon-boot-check.service | tr '\n' ' '))"
}
