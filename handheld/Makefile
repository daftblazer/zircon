# The handheld's system: thin wrapper around Buildroot with the external tree.
# Output goes to $(SHARD_OUT), downloads to $(SHARD_DL); both absolute.
SHARD_OUT ?= $(CURDIR)/build
SHARD_DL  ?= $(CURDIR)/dl
# Where the device's own firmware lies (adsp.mbn, adsp_dtb.mbn, *.jsn from Retroid's system). Not ours to put into git.
export SHARD_FW ?= $(CURDIR)/firmware
# Folder with zircon-ui and zircon-input for this device (`make interface`).
export SHARD_ZIRCON ?= $(SHARD_OUT)/interface
# The kernel stores who built it: keep the builder's names out of images.
export KBUILD_BUILD_USER = shard
export KBUILD_BUILD_HOST = shard

BR = $(MAKE) -C buildroot O=$(SHARD_OUT) BR2_EXTERNAL=$(CURDIR)/external BR2_DL_DIR=$(SHARD_DL)

all: $(SHARD_OUT)/.config
	$(BR)

$(SHARD_OUT)/.config: external/configs/shard_rp6_defconfig
	$(BR) shard_rp6_defconfig

# Zircon's interface from this repository, into $(SHARD_ZIRCON). The compiler must be there: `make toolchain` the first time.
interface:
	tools/interface.sh $(SHARD_OUT) $(SHARD_ZIRCON)

%:
	$(BR) $@

.PHONY: all interface
