#!/usr/bin/env bash
# Quitting a game by closing its window: a script that ignores SIGINT/SIGTERM and a real X window
# on the headless compositor's display; the quit must need no signal (backend/launch/tests/quit_x11.rs).
# Then the Windows test game in Zircon's own Wine (backend/launch/tests/windows.rs): pause, reset,
# quit through its window, and the save and registry kept.
#
#   ZIRCON_WINE=<wine tree> ZIRCON_WINE_PREFIX=<template prefix> tests/quit-test.sh
set -euo pipefail
cd "$(dirname "$0")/.."
for var in ZIRCON_WINE ZIRCON_WINE_PREFIX; do
    [ -n "${!var:-}" ] || { echo "set $var (a Wine tree / a template prefix made with it; docs/zircon.md)" >&2; exit 2; }
done
export SDL_AUDIO_DRIVER=dummy
cargo test -q -p zircon-launch --test quit_x11 --test windows --no-run
timeout 300 tests/headless.sh cargo test -q -p zircon-launch --test quit_x11 --test windows -- --ignored --nocapture
