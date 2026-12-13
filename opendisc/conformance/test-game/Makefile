# Builds the protocol test game into this directory's bin/test-game with the host toolchain
# (a C compiler, pkg-config and the SDL3 development files). Without them this fails:
# conformance/make.sh then skips the protocol disc and says so.
ROOT    := ../..
SDK_LIB := $(ROOT)/target/release/libopendisc_core_sdk.a
CFLAGS  ?= -O2 -g
CFLAGS  += -std=c11 -Wall -Wextra -Werror -I$(ROOT)/sdk/include

bin/test-game: src/main.c $(SDK_LIB) $(ROOT)/sdk/include/opendisc_core.h
	@mkdir -p bin
	cc $(CFLAGS) $$(pkg-config --cflags sdl3) src/main.c $(SDK_LIB) $$(pkg-config --libs sdl3) -lpthread -ldl -lm -o $@

# Always ask cargo; it does nothing when the SDK is up to date.
$(SDK_LIB) $(ROOT)/sdk/include/opendisc_core.h: FORCE
	cd $(ROOT) && cargo build --release -p opendisc-core-sdk

FORCE:
.PHONY: FORCE clean
clean:
	rm -rf bin
