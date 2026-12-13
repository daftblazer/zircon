#!/usr/bin/env bash
# System updates on the appliance (docs/repository-format.md, "System updates" and "Network"), and
# debug mode, without root:
# a tiny OCI image archive signed into a .hpkg on a drive folder, the text console acting as the appliance, the real
# root helpers (`zircon system stage`, `boot-check`) with their paths in a temp folder, and a
# stand-in `bootc` and bootloader counter (`boot-env`) that record what they're asked to do.
#
#   tests/system-update-test.sh        ~40 s (the image is made by scripts/make-oci-archive.py: no podman)
set -uo pipefail
cd "$(dirname "$0")/.."

cargo build -q --release --bin zircon --bin zircon-repo || exit 2
OD=$PWD/target/release/zircon
REPO=$PWD/target/release/zircon-repo
W=$(mktemp -d)
LOG=$W/play.log
fails=0

cleanup() {
    exec 3>&- 2>/dev/null
    kill "${PLAY:-}" 2>/dev/null
    [ $fails = 0 ] && rm -rf "$W"
}
trap cleanup EXIT
check() { local name=$1; shift; if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi; }
wait_for() {
    local re=$1 n=${2:-1} t=${3:-20} i
    for ((i = 0; i < t * 10; i++)); do
        [ "$(grep -cE "$re" "$LOG")" -ge "$n" ] && return 0
        sleep 0.1
    done
    echo "  (timed out waiting for \"$re\" #$n)"
    return 1
}
say() { echo "$1" >&3; }

# ---- a new system image, signed onto a drive ----
ARCH=$(uname -m)
mkdir -p "$W/img" "$W/media" "$W/data" "$W/state" "$W/run" "$W/keys"
python3 -I scripts/make-oci-archive.py "$W/new.ociarchive" zircon 2026.12.1 || exit 2
"$REPO" keygen --name "Zircon" --out "$W/project" >/dev/null || exit 2
"$REPO" keygen --name "Zircon" --out "$W/stranger" >/dev/null || exit 2
"$REPO" pack "$W/new.ociarchive" --key "$W/project/zircon.key" -o "$W/src/drive/updates" >/dev/null || exit 2
"$REPO" pack "$W/new.ociarchive" --key "$W/stranger/zircon.key" -o "$W/src/strange/updates" >/dev/null || exit 2
PKG=$W/src/drive/updates/system-zircon-2026.12.1-$ARCH.hpkg
check "zircon-repo made one .hpkg file for it" test -f "$PKG"
# The header is plain TOML right after the 12 bytes of magic and length.
check "its header says system, with the image's id, version and CPU" bash -c \
    "grep -aq 'kind = \"system\"' '$PKG' && grep -aq 'id = \"zircon\"' '$PKG' && grep -aq 'version = \"2026.12.1\"' '$PKG' && grep -aq 'arch = \"$ARCH\"' '$PKG'"
"$REPO" check "$W/src/drive/updates" >/dev/null
check "the drive checks out" [ $? = 0 ]

# ---- the appliance: the image's key, its system.toml, a stand-in bootc ----
cp "$W/project/zircon.pub" "$W/keys/"
printf 'id = "zircon"\nversion = "2026.11.6"\n' >"$W/system.toml"
cat >"$W/bootc" <<EOF
#!/bin/sh
echo "\$*" >>"$W/bootc.log"
case "\$1" in
switch) for a; do :; done; [ -f "\$a" ] && cp "\$a" "$W/switched.ociarchive" && echo sha256:new >"$W/staged" ;;
rollback) ;;
status) printf '{"status":{"booted":{"image":{"imageDigest":"%s"}},"staged":{"image":{"imageDigest":"%s"}}}}' "\$(cat "$W/booted")" "\$(cat "$W/staged" 2>/dev/null)" ;;
esac
EOF
chmod +x "$W/bootc"
echo sha256:old >"$W/booted"
cat >"$W/boot-env" <<EOF
#!/bin/sh
echo "\$*" >>"$W/boot-env.log"
case "\$1" in
try) echo "\$2" >"$W/tries" ;;
done) rm -f "$W/tries" ;;
esac
EOF
chmod +x "$W/boot-env"
boot_entry() { echo "BOOT_IMAGE=/vmlinuz rw ostree=/ostree/boot.0/default/abc/$1" >"$W/cmdline"; }
boot_entry 0
HELPER="--keys $W/keys --info $W/system.toml --state $W/state --run $W/run --bootc $W/bootc --boot-env $W/boot-env --cmdline $W/cmdline"

EXTRA=()
start_console() {
    mkfifo "$W/in.$1"
    "$OD" play --media-dir "$W/media" --data-dir "$W/data" --quiet-game \
        --system-info "$W/system.toml" --system-request "$OD system stage $HELPER" \
        --system-run-dir "$W/run" --system-restart "touch $W/restarted" "${EXTRA[@]}" \
        <"$W/in.$1" >>"$LOG" 2>&1 &
    PLAY=$!
    exec 3>"$W/in.$1"
}
stop_console() { say exit; exec 3>&-; wait "$PLAY" 2>/dev/null; }

echo "== a drive signed by a key the image doesn't ship"
start_console 1
check "insert screen" wait_for "INSERT SCREEN"
cp -r "$W/src/strange" "$W/media/strange"
# A system image isn't a matter of the console's trust store (only the image's own keys count),
# so there is no "Trust updates from" question for it.
check "offers the system update" wait_for "Install a system update\?"
check "no trust question for a system image" bash -c "! grep -q 'Trust updates from' '$LOG'"
check "says the console restarts" grep -q "The console restarts to finish" "$LOG"
say yes
check "the helper refuses it" wait_for "couldn't be installed: .*isn't signed by the key this system is locked to"
check "bootc was never asked" [ ! -e "$W/bootc.log" ]
check "no restart" [ ! -e "$W/restarted" ]
check "the bootloader isn't counting" [ ! -e "$W/tries" ]
rm -rf "$W/media/strange"
stop_console

echo "== the project's drive"
start_console 2
check "insert screen" wait_for "INSERT SCREEN" 2
cp -r "$W/src/drive" "$W/media/drive"
check "offers the system update" wait_for "Install a system update\?" 2
check "with its version" grep -q "System update 2026.12.1 (update from 2026.11.6)" "$LOG"
check "and who signed it" grep -q 'From "Zircon", key ' "$LOG"
say yes
check "staged; the console restarts" wait_for "System update 2026.12.1 is installed. The console restarts now"
check "restart asked for" bash -c "for i in \$(seq 30); do [ -e '$W/restarted' ] && exit 0; sleep 0.1; done; exit 1"
check "bootc switched to the checked copy" grep -qE "^switch --transport oci-archive --progress-fd [0-9]+ $W/state/system-update/system-2026.12.1.ociarchive$" "$W/bootc.log"
check "the image bootc got is the one on the drive" cmp -s "$W/switched.ociarchive" "$W/new.ociarchive"
check "the copy was removed afterwards" [ ! -e "$W/state/system-update/system-2026.12.1.ociarchive" ]
check "the update waits to prove itself" grep -q 'digest = "sha256:new"' "$W/state/system-update.toml"
check "the bootloader gives it 3 tries" grep -qx 3 "$W/tries"
rm -rf "$W/media/drive"
stop_console

echo "== the next boot reaches the insert screen: kept"
echo sha256:new >"$W/booted"
(sleep 1; touch "$W/run/shell-ready") &
"$OD" system boot-check --timeout 10 --reboot "touch $W/rebooted" $HELPER >/dev/null
check "boot check succeeds" [ $? = 0 ]
check "nothing pending" [ ! -e "$W/state/system-update.toml" ]
check "no rollback" bash -c "! grep -q rollback '$W/bootc.log'"
check "the bootloader stops counting" [ ! -e "$W/tries" ]
rm -f "$W/run/shell-ready"
start_console 3
check "the console says the system was updated" wait_for "The system was updated to 2026.12.1"
check "once" [ ! -e "$W/run/system-update-result" ]
stop_console

echo "== a new system that never reaches the insert screen: rolled back"
printf 'version = "2026.12.2"\ndigest = "sha256:newer"\nfrom = "2026.12.1"\n' >"$W/state/system-update.toml"
echo 3 >"$W/tries"
echo sha256:newer >"$W/booted"
"$OD" system boot-check --timeout 2 --reboot "touch $W/rebooted" $HELPER >/dev/null 2>&1
check "bootc rollback" grep -q "^rollback" "$W/bootc.log"
check "restarted into the previous system" [ -e "$W/rebooted" ]
check "the bootloader stops counting before the restart" [ ! -e "$W/tries" ]
echo sha256:new >"$W/booted"
"$OD" system boot-check --timeout 2 --reboot "true" $HELPER >/dev/null 2>&1
check "after the restart: the failure is reported" grep -q "update to 2026.12.2 didn't start, so the console went back to 2026.12.1" "$W/run/system-update-result"
start_console 4
check "the console says so" wait_for "update to 2026.12.2 didn't start"
stop_console

echo "== a new kernel that never boots: the bootloader falls back after its tries"
printf 'version = "2026.12.3"\ndigest = "sha256:other"\nfrom = "2026.12.1"\n' >"$W/state/system-update.toml"
echo -1 >"$W/tries"
boot_entry 1
: >"$W/bootc.log"
"$OD" system boot-check --timeout 2 --reboot "true" $HELPER >/dev/null 2>&1
check "reported" grep -q "update to 2026.12.3 didn't start, so the console went back to 2026.12.1" "$W/run/system-update-result"
check "the fallback is made the default" grep -q "^rollback" "$W/bootc.log"
check "the bootloader stops counting" [ ! -e "$W/tries" ]
check "nothing pending" [ ! -e "$W/state/system-update.toml" ]

echo "== switched off before the update was put in place"
printf 'version = "2026.12.4"\ndigest = "sha256:never"\nfrom = "2026.12.1"\n' >"$W/state/system-update.toml"
echo 3 >"$W/tries"
boot_entry 0
: >"$W/bootc.log"
"$OD" system boot-check --timeout 2 --reboot "true" $HELPER >/dev/null 2>&1
check "reported" grep -q "update to 2026.12.4 wasn't finished" "$W/run/system-update-result"
check "nothing undone" bash -c "! grep -q rollback '$W/bootc.log'"
check "the bootloader stops counting" [ ! -e "$W/tries" ]
check "nothing pending" [ ! -e "$W/state/system-update.toml" ]

echo "== an ordinary boot with a stray counter clears it"
echo 2 >"$W/tries"
"$OD" system boot-check --timeout 2 --reboot "true" $HELPER >/dev/null 2>&1
check "cleared" [ ! -e "$W/tries" ]

# ---- the same system update, from an HTTP source ----
echo "== an update address on a drive, then a system update over HTTP"
PORT=$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
mkdir -p "$W/web"
cp -r "$W/src/drive/updates" "$W/web/updates"
"$REPO" index "$W/web/updates" >/dev/null
check "zircon-repo listed the package for a network source" grep -q "system-zircon-2026.12.1-$ARCH.hpkg" "$W/web/updates/index.toml"
python3 -I -m http.server "$PORT" --bind 127.0.0.1 --directory "$W/web" >"$W/http.log" 2>&1 &
HTTP=$!
trap 'kill $HTTP 2>/dev/null; cleanup' EXIT
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$PORT/updates/index.toml" >/dev/null && break; sleep 0.1; done
reset_appliance() {
    rm -rf "$W/data/console.toml" "$W/data/update-cache" "$W/restarted" "$W/switched.ociarchive" "$W/staged" \
        "$W/state/system-update.toml" "$W/tries" "$W/media/"*
    : >"$W/bootc.log"
    echo sha256:old >"$W/booted"
    boot_entry 0
}
file_appears() { local f=$1 i; for ((i = 0; i < 50; i++)); do [ -e "$f" ] && return 0; sleep 0.1; done; return 1; }
reset_appliance
mkdir -p "$W/media/stick"
echo "http://127.0.0.1:$PORT/updates" >"$W/media/stick/zircon-update-source.txt"
start_console 5
check "asks before using the address" wait_for "UPDATE QUESTION: Fetch updates from this address\?.*127.0.0.1:$PORT/updates"
check "nothing is fetched before the answer" bash -c "! grep -q 'GET /updates/system-' '$W/http.log'"
say yes
check "the system package is fetched and offered" wait_for "UPDATE QUESTION: Install a system update\?"
check "the server was asked for the listing and the package" bash -c "grep -q 'GET /updates/index.toml' '$W/http.log' && grep -q 'GET /updates/system-zircon-2026.12.1-$ARCH.hpkg' '$W/http.log'"
say yes
check "staged from the downloaded copy" wait_for "System update 2026.12.1 is installed. The console restarts now"
check "bootc was given an image" file_appears "$W/switched.ociarchive"
check "the image bootc got is the one on the server" cmp -s "$W/switched.ociarchive" "$W/new.ociarchive"
check "the download was removed afterwards" bash -c "[ -z \"\$(ls '$W/data/update-cache/updates' 2>/dev/null)\" ]"
check "the address is kept in the console's settings" grep -q "update_source" "$W/data/console.toml"
stop_console

echo "== a tampered package on the server"
reset_appliance
cp "$W/web/updates/system-zircon-2026.12.1-$ARCH.hpkg" "$W/good.hpkg"
python3 -I -c '
import sys
p = sys.argv[1]
b = bytearray(open(p, "rb").read())
b[len(b) // 2] ^= 0xFF
open(p, "wb").write(b)' "$W/web/updates/system-zircon-2026.12.1-$ARCH.hpkg"
echo "update_source = \"http://127.0.0.1:$PORT/updates\"" >"$W/data/console.toml"
questions=$(grep -c 'UPDATE QUESTION: Install a system update' "$LOG")
start_console 6
check "the stored address is used at start; the package is refused" wait_for "info: An update was refused: system-zircon-2026.12.1-$ARCH.hpkg"
sleep 0.5
check "no question about a system update" bash -c "[ \$(grep -c 'UPDATE QUESTION: Install a system update' '$LOG') = $questions ]"
check "bootc was never asked" bash -c "! grep -q switch '$W/bootc.log'"
check "nothing half-downloaded is left where it is read" bash -c "[ -z \"\$(ls '$W/data/update-cache/updates' 2>/dev/null)\" ]"
cp "$W/good.hpkg" "$W/web/updates/system-zircon-2026.12.1-$ARCH.hpkg"

echo "== no address, and a server that isn't there"
say forget-update-source
check "forgetting the address" wait_for 'update address: ""'
say check-updates
check "no address: says so" wait_for "info: No update address is set"
stop_console
reset_appliance
mkdir -p "$W/media/stick"
echo "http://127.0.0.1:1/updates" >"$W/media/stick/zircon-update-source.txt"
start_console 7
check "asks about the address" wait_for "UPDATE QUESTION: Fetch updates from this address\?.*127.0.0.1:1/"
say yes
check "the address is stored" wait_for 'info: Updates will come from http://127.0.0.1:1/updates'
sleep 1
say check-updates
check "an unreachable server is reported, not crashed on" wait_for "info: Couldn't check for updates: can't reach the update server"
n=$(grep -c 'SETTINGS:' "$LOG")
say settings
check "the console still answers" wait_for "SETTINGS:" $((n + 1))
stop_console

# ---- an image built without keys (the default): not locked to a signer ----
echo "== an image without keys takes the stranger's drive"
mkdir -p "$W/nokeys" "$W/k-state" "$W/k-run"
cp "$W/system.toml" "$W/k-system.toml"
out=$("$OD" system stage "$W/src/strange" --keys "$W/nokeys" --info "$W/k-system.toml" --state "$W/k-state" \
    --run "$W/k-run" --bootc "$W/bootc" --boot-env "$W/boot-env" --cmdline "$W/cmdline" 2>&1)
echo "$out" >"$W/k-out"
check "the helper stages it" grep -q '^staged: 2026.12.1' "$W/k-out"
check "bootc switched to its checked copy" grep -qE "^switch .* $W/k-state/system-update/system-2026.12.1.ociarchive$" "$W/bootc.log"
rm -rf "$W/src/damaged"
"$REPO" pack "$W/new.ociarchive" --key "$W/stranger/zircon.key" -o "$W/src/damaged/updates" >/dev/null
f=$(find "$W/src/damaged/updates" -name "*.hpkg" | head -1)
printf 'x' | dd of="$f" bs=1 seek=$(( $(stat -c %s "$f") / 2 )) conv=notrunc status=none
rm -rf "$W/k-state"; mkdir -p "$W/k-state"
out=$("$OD" system stage "$W/src/damaged" --keys "$W/nokeys" --info "$W/k-system.toml" --state "$W/k-state" \
    --run "$W/k-run" --bootc "$W/bootc" --boot-env "$W/boot-env" --cmdline "$W/cmdline" 2>&1)
echo "$out" >"$W/k-out"
check "a damaged file is refused" grep -q "damaged or tampered" "$W/k-out"
check "and nothing is staged" bash -c "! grep -q '^staged' '$W/k-out' && [ ! -e '$W/k-state/system-update.toml' ]"

# ---- debug mode: the real root helper on files in the temp folder ----
echo "== a debugging key on a drive"
reset_appliance
printf '#!/bin/sh\nexec "%s" debug "$1" --run "%s" --keys-file "%s" --sshd-dir "%s" --group-file "%s" --group-fallback "%s" --systemctl "%s" --restorecon true --end-sessions true --uid %s --sudoers-file "%s" --dev-dir "%s"\n' \
    "$OD" "$W/run" "$W/debug_authorized_keys" "$W/sshd.d" "$W/group" "$W/lib-group" "$W/fake-systemctl" "$(id -u)" "$W/sudoers-zircon-debug" "$W/dev" >"$W/debug-request"
chmod +x "$W/debug-request"
printf 'root:x:0:\n' >"$W/group"
printf 'systemd-journal:x:190:\n' >"$W/lib-group"
printf '#!/bin/sh\necho "$*" >> "%s/systemctl.log"\n' "$W" >"$W/fake-systemctl"
chmod +x "$W/fake-systemctl"
# The marker is what the console reads to know it's on: the helper's drop-in.
EXTRA=(--debug-request "$W/debug-request" --debug-marker "$W/sshd.d/10-zircon-debug.conf")
KEYLINE="ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKsiVGZvDkCKDDkDt1X8lWuS5 test@console"
mkdir -p "$W/media/keystick"
echo "$KEYLINE" >"$W/media/keystick/zircon-debug.pub"
start_console 8
check "asks before allowing the key" wait_for "UPDATE QUESTION: Allow remote debugging from this key\?.*SHA256:"
check "nothing is allowed before the answer" bash -c "[ ! -e '$W/debug_authorized_keys' ]"
say no
sleep 0.5
check "no: nothing changes" bash -c "[ ! -e '$W/debug_authorized_keys' ] && [ ! -e '$W/systemctl.log' ]"
rm -rf "$W/media/keystick"
sleep 0.5
mkdir -p "$W/media/keystick2"
echo "$KEYLINE" >"$W/media/keystick2/zircon-debug.pub"
check "asks again for the next insertion" wait_for "UPDATE QUESTION: Allow remote debugging from this key\?" 2
say yes
check "debugging is on" wait_for "info: Remote debugging is on: ssh zircon@"
check "the key is the only one that can log in" grep -qx "$KEYLINE" "$W/debug_authorized_keys"
check "sshd is enabled and started" grep -q "enable --now sshd.service" "$W/systemctl.log"
check "only that user, key authentication only, no root" bash -c "grep -qx 'AllowUsers zircon' '$W/sshd.d/10-zircon-debug.conf' && grep -qx 'PasswordAuthentication no' '$W/sshd.d/10-zircon-debug.conf' && grep -qx 'PermitRootLogin no' '$W/sshd.d/10-zircon-debug.conf'"
check "the user may read the journal" grep -qx "systemd-journal:x:190:zircon" "$W/group"
say settings
check "the user may become root" grep -q "NOPASSWD" "$W/sudoers-zircon-debug"
check "Settings shows it on" wait_for "remote debugging: on"
say debug-off
check "switching it off" wait_for "info: Remote debugging is off"
check "the key is gone" [ ! -e "$W/debug_authorized_keys" ]
check "root is taken back" [ ! -e "$W/sudoers-zircon-debug" ]
check "sshd stopped and disabled" grep -q "disable --now sshd.service" "$W/systemctl.log"
check "the drop-in is gone" [ ! -e "$W/sshd.d/10-zircon-debug.conf" ]
stop_console
rm -rf "$W/media/"*

echo "== a debugging key with options"
mkdir -p "$W/media/badkey"
echo "command=\"/bin/sh\" $KEYLINE" >"$W/media/badkey/zircon-debug.pub"
asked=$(grep -c 'Allow remote debugging' "$LOG")
start_console 9
check "refused with a notice" wait_for "info: zircon-debug.pub: the key must start with"
sleep 0.3
check "and nothing is asked" bash -c "[ \$(grep -c 'Allow remote debugging' '$LOG') = $asked ]"
stop_console
EXTRA=()

echo
if [ $fails = 0 ]; then echo "system update test: all passed"; else echo "system update test: $fails failed (log: $LOG, dir: $W)"; fi
[ $fails = 0 ]
