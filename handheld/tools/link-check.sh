#!/bin/bash
# Tests the USB link on the PC: zircon-init's side and tools/rp6 over a pair of virtual serial ports.
set -u
here=$(cd "$(dirname "$0")/.." && pwd); t=$(mktemp -d); pass=0 fail=0
trap 'kill $pids 2>/dev/null; rm -rf "$t"' EXIT
check() { if [ "$2" = "$3" ]; then echo "PASS  $1"; pass=$((pass+1)); else echo "FAIL  $1: got '${2:0:200}'"; fail=$((fail+1)); fi; }
(cd "$here/zircon-init" && cargo build --release -q) || exit 1
socat pty,raw,echo=0,link="$t/a" pty,raw,echo=0,link="$t/b" & pids=$!
while [ ! -e "$t/b" ]; do sleep 0.1; done
"$here/zircon-init/target/release/zircon-init" --link "$t/a" & pids="$pids $!"
export ZIRCON_PORT=$t/b; rp6=$here/tools/rp6
check "answers" "$($rp6 wait 5)" "Zircon answers"
check "output and errors" "$($rp6 run 'echo one; echo two >&2')" $'one\ntwo'
$rp6 run 'exit 7'; check "exit code" $? 7
$rp6 run -t 1 'sleep 5'; check "time limit" $? 137
head -c 9000000 /dev/urandom > "$t/x"; chmod 750 "$t/x"
$rp6 put "$t/x" "$t/y"; check "9 MB there" "$(sha256sum < "$t/y")" "$(sha256sum < "$t/x")"
check "mode" "$(stat -c %a "$t/y")" 750
$rp6 get "$t/y" "$t/z"; check "9 MB back" "$(sha256sum < "$t/z")" "$(sha256sum < "$t/x")"
check "a folder that isn't there" "$($rp6 put "$t/x" /nowhere/x 2>&1)" "rp6: error No such file or directory (os error 2)"
printf 'put 644 1000 %s/half\nonly this' "$t" > "$t/b"; sleep 7
check "goes on after half a request" "$($rp6 run 'echo still here')" "still here"
check "half a file is not left as a whole one" "$(ls "$t/half" 2>/dev/null)" ""
check "unknown request" "$($rp6 reboot 2>&1; $rp6 run true; echo $?)" $'ok\n0'
check "hands the screen over" "$($rp6 screen off 2>&1; $rp6 screen on 2>&1)" $'ok\nok'
check "refuses a screen that is neither" "$($rp6 screen maybe 2>&1)" "rp6: error not understood: screen maybe"
echo "link-check: $pass passed, $fail failed, 0 skipped"; [ $fail = 0 ]
