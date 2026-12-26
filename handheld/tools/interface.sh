#!/bin/sh
# Builds Zircon's interface for the handheld from this repository, with Buildroot's compiler: tools/interface.sh OUT DEST
# OUT is Buildroot's output (absolute; its compiler must be built), DEST gets zircon-ui and zircon-input.
set -eu
h=$1/host; dest=$2; t=aarch64-unknown-linux-gnu; s=$h/aarch64-buildroot-linux-gnu/sysroot
cd "$(dirname "$0")/../.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$1/interface-target}"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$h/bin/aarch64-linux-gcc"
export CC_aarch64_unknown_linux_gnu="$h/bin/aarch64-linux-gcc" CXX_aarch64_unknown_linux_gnu="$h/bin/aarch64-linux-g++"
export AR_aarch64_unknown_linux_gnu="$h/bin/aarch64-linux-gcc-ar"
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_SYSROOT_DIR="$s" PKG_CONFIG_LIBDIR="$s/usr/lib/pkgconfig:$s/usr/share/pkgconfig"
cargo build --release --locked --target $t -p zircon-ui -p zircon-input --features zircon-input/service -j "${JOBS:-4}"
mkdir -p "$dest"
for b in zircon-ui zircon-input; do "$h/bin/aarch64-linux-strip" -o "$dest/$b" "$CARGO_TARGET_DIR/$t/release/$b"; done
