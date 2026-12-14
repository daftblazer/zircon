#!/usr/bin/env bash
# Builds the conformance kit (docs/test-discs.md): test media for players, with no game files.
#
#   conformance/make.sh <outdir>
#
#   <outdir>/valid/<name>/    discs a player must play (or show correctly)
#   <outdir>/invalid/<name>/  discs a player must refuse, with a clear message
#   <outdir>/cards/<name>/    memory cards
#   <outdir>/SKIPPED          one line per part that could not be built, and why (absent if none)
#
# Needs python3 and cargo. Two parts need more and are skipped (and listed) when it is missing:
#   protocol-game  a C compiler and the SDL3 development files
#   windows-game   clang, llvm-dlltool and lld-link (no MinGW)
# OPENDISC_MAKER=<path> uses a built opendisc-maker instead of `cargo run`.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
out=${1:?usage: conformance/make.sh <outdir>}
[ -e "$out" ] && [ -n "$(ls -A "$out" 2>/dev/null)" ] && { echo "$out is not empty" >&2; exit 2; }
mkdir -p "$out"
out=$(cd "$out" && pwd)
skipped=$out/SKIPPED

maker() {
    if [ -n "${OPENDISC_MAKER:-}" ]; then "$OPENDISC_MAKER" "$@"
    else (cd "$root" && cargo run -q -p opendisc-maker -- "$@"); fi
}
skip() { echo "$1" | tee -a "$skipped" >&2; }

# Fixed ids, so a card made once works with every build of the kit. They show every form of id:
# a Steam id, a GOG id, a game from no store (uuid:) and a variant (+ after the store's id). The
# numbers are made up and belong to no real game.
id_shell=steam:3000001
id_set=uuid:8a1d2c3e-4f50-4a61-b072-83940a5b6c7d
id_protocol=steam:3000002
id_windows=gog:1000000003
id_art=gog:1000000004+hd-patch
id_multi=steam:3000005
id_unknown=steam:3000006

shell_game() { # <dir>: the shell-script game, in <dir>/game
    mkdir -p "$1"
    cat > "$1/hello.sh" <<'EOF'
#!/bin/sh
# Conformance game: proves it ran, and writes a marker where a player keeps the game's saves.
marker="${XDG_DATA_HOME:-${HOME:-.}/.local/share}/opendisc-conformance/marker.txt"
mkdir -p "$(dirname "$marker")" 2>/dev/null
echo "OPENDISC-CONFORMANCE ran in $(pwd)"
echo "ran" > "$marker" 2>/dev/null && echo "OPENDISC-CONFORMANCE marker $marker"
sleep "${OPENDISC_CONFORMANCE_SECONDS:-3}"
EOF
    chmod +x "$1/hello.sh"
}

png() { # <file> <width> <height>: a solid-colour PNG
    python3 -I - "$@" <<'EOF'
import struct, sys, zlib
path, w, h = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
def chunk(t, d):
    c = struct.pack(">I", len(d)) + t + d
    return c + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
row = b"\x00" + bytes([40, 90, 160]) * w
data = zlib.compress(row * h, 9)
open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", data) + chunk(b"IEND", b""))
EOF
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/opendisc-conformance.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

# --- valid discs ---------------------------------------------------------------------------
shell_game "$tmp/shell"
maker new-game "$out/valid/shell-linux" --title "Conformance: shell game" --id $id_shell \
    --launch "platform=linux-x86_64,exec=hello.sh" --from "$tmp/shell" >/dev/null

# Several entries: a reserved platform first (a player that can't run it skips it), a Windows
# build before the Linux one (a Linux player takes its own platform's entry anyway), then the
# runnable Linux entry.
maker new-game "$out/valid/multi-launch" --title "Conformance: several launch entries" --id $id_multi \
    --launch "platform=linux-aarch64,exec=hello.sh" \
    --launch "platform=windows-x86_64,exec=hello.sh" \
    --launch "platform=linux-x86_64,exec=hello.sh" \
    --from "$tmp/shell" >/dev/null

# An entry from a later version (a platform this version doesn't know) next to one it runs: the
# player skips the first and starts the second. Also carries a version.
maker new-game "$out/valid/unknown-entry" --title "Conformance: entry from a later version" \
    --id $id_unknown --version "1.0 test" \
    --launch "platform=linux-x86_64,exec=hello.sh" --from "$tmp/shell" >/dev/null
printf '\n[[launch]]\nplatform = "macos-arm64"\nexec = "hello.sh"\n' \
    >> "$out/valid/unknown-entry/opendisc.toml"

# A two-disc set: same id, disc = [1,2] and [2,2].
maker new-game "$out/valid/set-1of2" --title "Conformance: two-disc set" --id $id_set --disc 1/2 \
    --launch "platform=linux-x86_64,exec=hello.sh" --from "$tmp/shell" >/dev/null
maker new-game "$out/valid/set-2of2" --title "Conformance: two-disc set" --id $id_set --disc 2/2 \
    --launch "platform=linux-x86_64,exec=hello.sh" --from "$tmp/shell" >/dev/null

# A disc with all five art files at their fixed paths and sizes.
maker new-game "$out/valid/with-art" --title "Conformance: art" --id $id_art \
    --launch "platform=linux-x86_64,exec=hello.sh" --from "$tmp/shell" >/dev/null
mkdir -p "$out/valid/with-art/art"
png "$out/valid/with-art/art/title.png" 1024 512
png "$out/valid/with-art/art/label.png" 2835 2835
png "$out/valid/with-art/art/icon.png" 512 512
png "$out/valid/with-art/art/backdrop.png" 1920 1080
png "$out/valid/with-art/art/case.png" 3295 2232

# The protocol game (a disc whose launch entry says protocol = 0).
if ! make -C "$here/test-game" bin/test-game >"$tmp/pg.log" 2>&1; then
    skip "valid/protocol-game: a C compiler or the SDL3 development files are missing ($(grep -v "^make" "$tmp/pg.log" 2>/dev/null | tail -n1))"
else
    mkdir -p "$tmp/protocol"
    cp "$here/test-game/bin/test-game" "$here/test-game/game/title.txt" "$tmp/protocol/"
    maker new-game "$out/valid/protocol-game" --title "Conformance: console protocol" --id $id_protocol \
        --launch "platform=linux-x86_64,exec=test-game,protocol=0" \
        --from "$tmp/protocol" >/dev/null
fi

# The Windows game.
if command -v clang >/dev/null && command -v llvm-dlltool >/dev/null && command -v lld-link >/dev/null \
    && make -C "$here/windows-game" >"$tmp/wg.log" 2>&1; then
    mkdir -p "$tmp/windows"
    cp "$here/windows-game/bin/windows-game.exe" "$tmp/windows/"
    maker new-game "$out/valid/windows-game" --title "Conformance: Windows game" --id $id_windows \
        --launch "platform=windows-x86_64,exec=windows-game.exe" \
        --from "$tmp/windows" >/dev/null
else
    skip "valid/windows-game: clang, llvm-dlltool and lld-link are needed ($(grep -v "^make" "$tmp/wg.log" 2>/dev/null | tail -n1))"
fi

# --- invalid discs -------------------------------------------------------------------------
invalid() { # <name> <manifest text> [make-exec: yes|no]
    local d=$out/invalid/$1
    mkdir -p "$d/game"
    printf '%s\n' "$2" > "$d/opendisc.toml"
    [ "${3:-yes}" = yes ] && cp "$tmp/shell/hello.sh" "$d/game/hello.sh"
    return 0
}
head='id = "steam:3000099"
title = "Conformance: invalid disc"'

# Format 0 (experimental): a player must say it was made with an experimental format.
invalid old-format 'format = 0
type = "game"
id = "steam:3000099"
title = "Conformance: old format"
disc = [1, 1]

[game]
core = "test-core"
saves = "card"'

invalid unknown-platform "opendisc = 1
$head

[[launch]]
platform = \"macos-arm64\"
exec = \"hello.sh\""

# The old `runtime` field: Zircon runs Linux programs on its own libraries, so a manifest that
# still names a runtime is refused, by field name.
invalid runtime-field "opendisc = 1
$head

[[launch]]
platform = \"linux-x86_64\"
runtime = \"steamrt4\"
exec = \"hello.sh\""

# The `saves` list no longer exists (everything a game writes goes to the card): refused by name.
invalid saves-field "opendisc = 1
$head
saves = [\"home/ok\"]

[[launch]]
platform = \"linux-x86_64\"
exec = \"hello.sh\""

# The `tested_with` hint no longer exists (no player read it): refused by name.
invalid tested-with-field "opendisc = 1
$head

[[launch]]
platform = \"linux-x86_64\"
exec = \"hello.sh\"
tested_with = \"Zircon\""

# Only plain files and folders: a symlink in game/ (here to a host file) fails the check.
invalid symlink "opendisc = 1
$head

[[launch]]
platform = \"linux-x86_64\"
exec = \"hello.sh\""
ln -s /etc/hostname "$out/invalid/symlink/game/host"

# The root is reserved: extra files go in extras/.
invalid stray-root-file "opendisc = 1
$head

[[launch]]
platform = \"linux-x86_64\"
exec = \"hello.sh\""
echo notes > "$out/invalid/stray-root-file/notes.txt"

invalid missing-exec "opendisc = 1
$head

[[launch]]
platform = \"linux-x86_64\"
exec = \"not-there.sh\"" yes

invalid exec-outside-game "opendisc = 1
$head

[[launch]]
platform = \"linux-x86_64\"
exec = \"../opendisc.toml\""

invalid no-launch "opendisc = 1
$head"

invalid newer-format "opendisc = 2
$head

[[launch]]
platform = \"linux-x86_64\"
exec = \"hello.sh\""

# Ids that break the grammar of "Id rules": the old bare UUID, an empty store id, an uppercase
# store key, a variant that is too long.
bad_id() { # <name> <id>
    invalid "$1" "opendisc = 1
id = \"$2\"
title = \"Conformance: invalid id\"

[[launch]]
platform = \"linux-x86_64\"
exec = \"hello.sh\""
}
bad_id bad-id-bare-uuid 5f0c7a52-3b1e-4d8a-9c62-0e4b7d1f9a99
bad_id bad-id-empty-store-id "steam:"
bad_id bad-id-uppercase-store "Steam:1"
bad_id bad-id-long-variant "steam:1+abcdefghijklmnopqrstuvwxyz0123456"

# --- memory cards --------------------------------------------------------------------------
maker card "$out/cards/blank" --name "Conformance card (blank)" >/dev/null
maker card "$out/cards/with-save" --name "Conformance card (with a save)" >/dev/null
# The save folder is the id with ":" replaced by "-".
save=$out/cards/with-save/saves/${id_shell//:/-}
mkdir -p "$save/save"
echo "counter=42" > "$save/save/counter.txt"
cat > "$save/meta.toml" <<EOF
title = "Conformance: shell game"
last_played = 2026-12-01T12:00:00Z
playtime_s = 42
EOF

echo "conformance kit written to $out"
[ -f "$skipped" ] && echo "skipped parts are listed in $skipped"
exit 0
