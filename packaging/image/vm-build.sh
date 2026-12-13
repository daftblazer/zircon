#!/bin/bash
# Builds the bootable images (raw, iso) inside a build VM instead of with sudo on the host.
# bootc-image-builder needs real root (loop devices, mounts); in the VM it has it, while QEMU
# itself runs as you, so the host needs no sudo and no sudoers rule.
#
#   packaging/image/vm-build.sh raw          build the OCI image here, then the raw image
#                                            in the VM; result in packaging/image/output/<arch>/
#   packaging/image/vm-build.sh installer   the installer stick's image (replaces iso): a GPT image to
#                                            write to a USB stick, in packaging/image/output/<arch>/installer/
#   packaging/image/vm-build.sh up           start it (made on first use) and wait until it's ready
#   packaging/image/vm-build.sh shell        ssh into the build VM (starts it)
#   packaging/image/vm-build.sh stop         power it off
#
# The VM (Fedora Cloud, podman, 80 GB disk) is made on first use in $ZIRCON_BUILD_VM
# (default ~/.cache/zircon-build-vm). It runs only while a build does. x86_64 images only.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
VM=${ZIRCON_BUILD_VM:-$HOME/.cache/zircon-build-vm}
PORT=${ZIRCON_BUILD_VM_PORT:-2231}
FEDORA=44
CLOUD=Fedora-Cloud-Base-Generic-$FEDORA-1.7.x86_64.qcow2
URL=https://download.fedoraproject.org/pub/fedora/linux/releases/$FEDORA/Cloud/x86_64/images
BIB=quay.io/centos-bootc/bootc-image-builder:latest
ARCH=x86_64

vm() { ssh -q -i "$VM/key" -p "$PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o ConnectTimeout=5 -o ServerAliveInterval=30 root@127.0.0.1 "$@"; }
running() { [ -f "$VM/qemu.pid" ] && kill -0 "$(cat "$VM/qemu.pid")" 2>/dev/null; }

setup() { # first use: the disk, a key, cloud-init's first-boot settings
    mkdir -p "$VM"
    if [ ! -f "$VM/base.qcow2" ]; then
        echo "== downloading $CLOUD"
        curl -fsSL -o "$VM/$CLOUD" "$URL/$CLOUD"
        curl -fsSL -o "$VM/CHECKSUM" "$URL/Fedora-Cloud-$FEDORA-1.7-x86_64-CHECKSUM"
        h=$(awk -v f="($CLOUD)" '$1 == "SHA256" && $2 == f {print $4}' "$VM/CHECKSUM")
        [ -n "$h" ] && (cd "$VM" && echo "$h  $CLOUD" | sha256sum -c)
        mv "$VM/$CLOUD" "$VM/base.qcow2"
    fi
    [ -f "$VM/key" ] || ssh-keygen -q -t ed25519 -N '' -C zircon-build-vm -f "$VM/key"
    if [ ! -f "$VM/disk.qcow2" ]; then
        qemu-img create -q -f qcow2 -F qcow2 -b base.qcow2 "$VM/disk.qcow2" 80G
        mkdir -p "$VM/seed"
        printf 'instance-id: zircon-build-vm\nlocal-hostname: zircon-build\n' >"$VM/seed/meta-data"
        cat >"$VM/seed/user-data" <<EOF
#cloud-config
disable_root: false
ssh_pwauth: false
users:
  - name: root
    ssh_authorized_keys:
      - $(cat "$VM/key.pub")
growpart: {mode: auto, devices: ["/"]}
packages: [podman]
runcmd:
  - [touch, /var/lib/zircon-build-ready]
EOF
        touch "$VM/first-boot"
    fi
}

start() {
    running && return 0
    setup
    local seed=() server=
    if [ -f "$VM/first-boot" ]; then # cloud-init reads its settings from a short-lived local server
        python3 -m http.server -b 127.0.0.1 -d "$VM/seed" 2232 >/dev/null 2>&1 &
        server=$!
        seed=(-smbios "type=1,serial=ds=nocloud;s=http://10.0.2.2:2232/")
    fi
    qemu-system-x86_64 -machine q35,accel=kvm -cpu host -smp 8 -m 12G \
        -drive "if=virtio,file=$VM/disk.qcow2,format=qcow2,discard=unmap" \
        -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$PORT-:22" -device virtio-net-pci,netdev=n0 \
        "${seed[@]}" -display none -serial "file:$VM/serial.log" \
        -daemonize -pidfile "$VM/qemu.pid"
    local t=$((SECONDS + 900))
    until vm test -e /var/lib/zircon-build-ready 2>/dev/null; do
        [ $SECONDS -lt $t ] || { echo "build VM didn't come up (log: $VM/serial.log)" >&2; stop; exit 1; }
        sleep 5
    done
    [ -n "$server" ] && kill "$server" 2>/dev/null && rm -f "$VM/first-boot"
    return 0
}

stop() {
    running || return 0
    vm systemctl poweroff 2>/dev/null || true
    for _ in $(seq 60); do running || return 0; sleep 1; done
    kill "$(cat "$VM/qemu.pid")" 2>/dev/null || true
}

case ${1:-} in
iso)
    echo "The anaconda ISO is replaced by the installer stick: $0 installer (see README.md, \"Installing to internal storage\")." >&2
    exit 2
    ;;
installer) ;;
raw) type=raw dir=image ;;
shell) start; exec ssh -i "$VM/key" -p "$PORT" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null root@127.0.0.1 ;;
up) start; echo "build VM up (ssh port $PORT)"; exit 0 ;;
stop) stop; exit 0 ;;
*) echo "usage: $0 raw|installer|shell|stop" >&2; exit 2 ;;
esac

if [ "$1" = installer ]; then
    "$HERE/build.sh" # the system image
    NAME=zircon-installer TARGET=installer "$HERE/build.sh" # the installer's root
    start
    trap stop EXIT
    echo "== copying the images into the build VM"
    podman save localhost/zircon:$ARCH | vm podman load
    podman save localhost/zircon-installer:$ARCH | vm podman load
    echo "== making the installer image in the build VM"
    vm bash -s -- localhost/zircon-installer:$ARCH localhost/zircon:$ARCH /root/installer/zircon-installer.img \
        <"$HERE/make-installer-image.sh"
    OUT=$HERE/output/$ARCH/installer
    mkdir -p "$OUT"
    echo "== copying the result out"
    vm "cat /root/installer/zircon-installer.img" >"$OUT/zircon-installer.img"
    vm "rm -rf /root/installer; podman rmi localhost/zircon-installer:$ARCH localhost/zircon:$ARCH >/dev/null; podman image prune -f >/dev/null" || true
    find "$OUT" -type f -printf '%p (%s bytes)\n'
    exit 0
fi

"$HERE/build.sh" # the OCI image, rootless, here
IMAGE=localhost/zircon:$ARCH
start
trap stop EXIT
echo "== copying $IMAGE into the build VM"
podman save "$IMAGE" | vm podman load
echo "== bootc-image-builder ($type) in the build VM"
vm "rm -rf /root/out && mkdir -p /root/out && podman run --rm --privileged --pull=newer \
    --security-opt label=type:unconfined_t -v /root/out:/output \
    -v /var/lib/containers/storage:/var/lib/containers/storage \
    $BIB --type $type --target-arch $ARCH --rootfs btrfs $IMAGE"
OUT=$HERE/output/$ARCH/$dir
mkdir -p "$OUT"
echo "== copying the result out"
vm "cd /root/out/$dir && tar -cf - ." | tar -xf - -C "$OUT"
vm "rm -rf /root/out; podman image prune -f >/dev/null; podman rmi $IMAGE >/dev/null" || true
find "$OUT" -type f \( -name '*.raw' -o -name '*.iso' \) -printf '%p (%s bytes)\n'
