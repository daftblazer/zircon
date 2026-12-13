#!/usr/bin/env bash
# Runs a command on a headless display of its own (1280x720 unless HEADLESS_SIZE), in one of the
# console's two compositors, so a test looks the same on any machine and nothing opens on the
# desktop.
# Screenshots: the shell's `shot`.
#
#   tests/headless.sh <command> [args...]                  cage if installed (and no HEADLESS_GAMESCOPE_ARGS), else gamescope
#   COMPOSITOR=cage|gamescope tests/headless.sh <command>  that one (cage needs grim too)
#   HEADLESS_SIZE=1920x1080 tests/headless.sh <command>     another display size (gamescope)
#   HEADLESS_GAMESCOPE_ARGS="-e" tests/headless.sh <command>   more gamescope options
#
# Muted: SDL_AUDIO_DRIVER=dummy covers SDL games, but Wine and other programs talk to the sound
# server themselves, so every stream goes to a null sink made for the run (PULSE_SINK).
set -euo pipefail
# Not the desktop's: the command gets the compositor's display.
unset WAYLAND_DISPLAY DISPLAY
if [ -z "${COMPOSITOR:-}" ]; then
    COMPOSITOR=gamescope
    # gamescope options mean the test needs gamescope.
    [ -z "${HEADLESS_GAMESCOPE_ARGS:-}" ] && command -v cage >/dev/null && COMPOSITOR=cage
fi
SIZE=${HEADLESS_SIZE:-1280x720}
W=${SIZE%x*} H=${SIZE#*x}
export SDL_AUDIO_DRIVER=dummy
if command -v pactl >/dev/null; then
    SINK=zircon-test-mute-$$
    if MOD=$(pactl load-module module-null-sink sink_name="$SINK" 2>/dev/null); then
        export PULSE_SINK=$SINK
    fi
fi
case "$COMPOSITOR" in
cage)
    export WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_LIBINPUT_NO_DEVICES=1
    CMD=(cage -- "$@") ;;
gamescope)
    # HEADLESS_GAMESCOPE_ARGS: more gamescope options, split on spaces (the dock test: -e).
    # shellcheck disable=SC2086
    CMD=(gamescope --backend headless -W "$W" -H "$H" -w "$W" -h "$H" ${HEADLESS_GAMESCOPE_ARGS:-} -- "$@") ;;
*)
    echo "COMPOSITOR is cage or gamescope" >&2; exit 2 ;;
esac
[ -z "${MOD:-}" ] && exec "${CMD[@]}"
# The null sink is removed when the compositor ends; signals (timeout's TERM) go on to it.
"${CMD[@]}" &
PID=$!
trap 'kill -TERM $PID 2>/dev/null' TERM INT HUP
status=0
wait $PID || status=$?
# A trapped signal ends the first wait early: wait for the compositor itself.
kill -0 $PID 2>/dev/null && { wait $PID || status=$?; }
pactl unload-module "$MOD" 2>/dev/null
exit $status
