#!/usr/bin/env bash
# The template Windows prefix every game's own prefix is copied from:
# made by Zircon's Wine with no display, the Windows user `player`, DXVK's and vkd3d-proton's
# libraries in its system folders (the launcher tells Wine to load them: WINEDLLOVERRIDES).
#
#   packaging/wine/make-prefix.sh <wine tree> <prefix>
#
# The image build runs it once (/usr/lib/zircon/wine -> /usr/lib/zircon/wine-prefix); for
# development: ZIRCON_WINE and ZIRCON_WINE_PREFIX name a tree and a template made with it.
set -euo pipefail
W=$(realpath "${1:?usage: make-prefix.sh <wine tree> <prefix>}")
export WINEPREFIX=$(realpath -m "${2:?usage: make-prefix.sh <wine tree> <prefix>}")
# No screen, no browser or .NET installers asked for, and the user's name is fixed.
export WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml=d" USER=player LOGNAME=player
unset DISPLAY WAYLAND_DISPLAY
rm -rf "$WINEPREFIX"
"$W/bin/wineboot" -i >/dev/null 2>&1
"$W/bin/wineserver" -w
sys=$WINEPREFIX/drive_c/windows
cp "$W"/share/dxvk/x64/*.dll "$W"/share/vkd3d-proton/x64/*.dll "$sys/system32/"
cp "$W"/share/dxvk/x32/*.dll "$W"/share/vkd3d-proton/x32/*.dll "$sys/syswow64/"
# Controllers reach games through SDL only, never as raw HID devices: one pad shows up once.
"$W/bin/wine" reg add 'HKLM\System\CurrentControlSet\Services\winebus' /v DisableHidraw /t REG_DWORD /d 1 /f >/dev/null 2>&1
"$W/bin/wineserver" -w
# Wine never updates a prefix by itself (it would, with its small window, whenever its files' dates
# differ from the ones seen here, as they do on an installed system): the launcher does it, with
# no window, when the console's Wine changes.
echo disable >"$WINEPREFIX/.update-timestamp"
[ -d "$WINEPREFIX/drive_c/users/player" ] || { echo "no C:\\users\\player in the new prefix" >&2; exit 1; }
[ -f "$sys/system32/d3d11.dll" ] && [ -f "$sys/syswow64/d3d11.dll" ] || { echo "DXVK is not in the new prefix" >&2; exit 1; }
