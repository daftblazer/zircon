# The handheld's system: thin wrapper around Buildroot with the external tree.
# Output goes to $(ZIRCON_OUT), downloads to $(ZIRCON_DL); both absolute.
ZIRCON_OUT ?= $(CURDIR)/build
ZIRCON_DL  ?= $(CURDIR)/dl
# Where the device's own firmware lies (adsp.mbn, adsp_dtb.mbn, *.jsn from Retroid's system). Not ours to put into git.
export ZIRCON_FW ?= $(CURDIR)/firmware
# Folder with zircon-ui and zircon-input for this device (`make interface`).
export ZIRCON_UI_DIR ?= $(ZIRCON_OUT)/interface
# The kernel stores who built it: keep the builder's names out of images.
export KBUILD_BUILD_USER = zircon
export KBUILD_BUILD_HOST = zircon

BR = $(MAKE) -C buildroot O=$(ZIRCON_OUT) BR2_EXTERNAL=$(CURDIR)/external BR2_DL_DIR=$(ZIRCON_DL)

all: $(ZIRCON_OUT)/.config
	$(BR)

$(ZIRCON_OUT)/.config: external/configs/zircon_rp6_defconfig
	$(BR) zircon_rp6_defconfig

# Zircon's interface from this repository, into $(ZIRCON_UI_DIR). The compiler must be there: `make toolchain` the first time.
interface:
	tools/interface.sh $(ZIRCON_OUT) $(ZIRCON_UI_DIR)

%:
	$(BR) $@

.PHONY: all interface
