#!/usr/bin/env bash
# Sourced by the tests: makes the test discs from the conformance kit (tests/test-kit.sh) and
# tests/media/. Needs `cd` to the repo root first.
#
#   kit_init                       sets KIT (the kit folder) and MAKER (novadisc-maker)
#   protocol_disc OUT TITLE [N]    a disc of the protocol game (test-game); N card slots (default 1)
#   plain_disc OUT TITLE [AFTER]   a plain game (tests/media/plain-game); quits by itself after
#                                  AFTER ticks when given
#   disc_id DIR                    the id in DIR/novadisc.toml, in its card folder form (: -> -)
#   toml_get FILE KEY              a top-level `key = "value"` of a toml file

kit_init() {
    KIT=$(tests/test-kit.sh) || exit 2
    MAKER=$(tests/test-kit.sh --maker) || exit 2
    [ -x "$KIT/valid/protocol-game/game/test-game" ] || {
        echo "the kit has no valid/protocol-game: it needs a C compiler and the SDL3 development files" >&2
        exit 2
    }
}

disc_id() { sed -n 's/^id = "\(.*\)"/\1/p' "$1/novadisc.toml" | sed 's/:/-/'; }
toml_get() { sed -n "s/^$2 = \"\\(.*\\)\"/\\1/p" "$1" | head -1; }

protocol_disc() { # OUT TITLE [slots]
    local src
    src=$(mktemp -d "${TMPDIR:-/tmp}/proto-game.XXXXXX")
    cp -r "$KIT/valid/protocol-game/game/." "$src"/
    [ -n "${3:-}" ] && echo "$3" >"$src/slots.txt"
    "$MAKER" new-game "$1" --title "$2" --launch "platform=linux-x86_64,exec=test-game,protocol=0" \
        --from "$src" >/dev/null || return 1
    rm -rf "$src"
}

plain_disc() { # OUT TITLE [exit-after]
    local src
    src=$(mktemp -d "${TMPDIR:-/tmp}/plain-game.XXXXXX")
    cp -r tests/media/plain-game/game/. "$src"/
    [ -n "${3:-}" ] && echo "$3" >"$src/exit-after"
    "$MAKER" new-game "$1" --title "$2" --launch "platform=linux-x86_64,exec=plain-game" \
        --from "$src" >/dev/null || return 1
    rm -rf "$src"
}

# in_headless "$0" "$@": re-runs the calling script inside a headless gamescope (tests/headless.sh)
# with sound muted, once. Every game run of the checks happens inside it, never on the desktop.
in_headless() {
    export SDL_AUDIO_DRIVER=dummy
    [ -z "${ZIRCON_IN_HEADLESS:-}" ] || return 0
    # gamescope doesn't hand on its child's exit status: the script writes it to a file.
    local status rc
    status=$(mktemp)
    ZIRCON_IN_HEADLESS=1 ZIRCON_STATUS_FILE=$status \
        "$(dirname "${BASH_SOURCE[0]}")/headless.sh" bash -c '"$@"; echo $? >"$ZIRCON_STATUS_FILE"' _ "$@"
    rc=$(cat "$status" 2>/dev/null)
    rm -f "$status"
    exit "${rc:-1}"
}
