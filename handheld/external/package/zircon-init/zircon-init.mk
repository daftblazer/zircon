################################################################################
#
# zircon-init
#
################################################################################

ZIRCON_INIT_VERSION = 0.1
ZIRCON_INIT_SITE = $(BR2_EXTERNAL_ZIRCON_PATH)/../zircon-init
ZIRCON_INIT_SITE_METHOD = local
ZIRCON_INIT_LICENSE = GPL-3.0-or-later
ZIRCON_INIT_OVERRIDE_SRCDIR_RSYNC_EXCLUSIONS = --exclude target

# A local source skips Buildroot's download step, where crates are vendored:
# fetch the locked crates into Buildroot's cargo home so the --offline build finds them.
define ZIRCON_INIT_FETCH_CRATES
	cd $(@D) && CARGO_HOME=$(BR_CARGO_HOME) $(HOST_DIR)/bin/cargo fetch --locked
endef
ZIRCON_INIT_PRE_BUILD_HOOKS += ZIRCON_INIT_FETCH_CRATES

# The kernel starts /init from an initramfs.
define ZIRCON_INIT_LINK_INIT
	ln -sf usr/bin/zircon-init $(TARGET_DIR)/init
endef
ZIRCON_INIT_POST_INSTALL_TARGET_HOOKS += ZIRCON_INIT_LINK_INIT

# Keep the build machine's paths out of the binary.
ZIRCON_INIT_CARGO_ENV = \
	RUSTFLAGS="--remap-path-prefix=$(BR_CARGO_HOME)=/cargo --remap-path-prefix=$(@D)=/src"

$(eval $(cargo-package))
