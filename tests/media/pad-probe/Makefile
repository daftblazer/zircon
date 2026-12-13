# The gamepad probes for tests/input-test.sh:
#   bin/pad-probe      native Linux, built with the host's C compiler and SDL3, lists what SDL sees
#   bin/pad-probe.exe  Windows, built with clang and lld (no MinGW, no C library), lists XInput
#                      pads and DirectInput game controllers
CFLAGS ?= -O2
WINFLAGS := --target=x86_64-pc-windows-msvc -ffreestanding -fno-builtin -fno-stack-protector \
            -mno-stack-arg-probe -Wall -Wextra -Werror

all: bin/pad-probe bin/pad-probe.exe

bin/pad-probe: src/probe.c
	@mkdir -p bin
	cc $(CFLAGS) -Wall -Wextra -Werror $$(pkg-config --cflags sdl3) src/probe.c $$(pkg-config --libs sdl3) -o $@

bin/pad-probe.exe: src/probe-win.c src/kernel32.def src/xinput1_4.def src/dinput8.def
	@mkdir -p bin
	llvm-dlltool -m i386:x86-64 -d src/kernel32.def -l bin/kernel32.lib
	llvm-dlltool -m i386:x86-64 -d src/xinput1_4.def -l bin/xinput1_4.lib
	llvm-dlltool -m i386:x86-64 -d src/dinput8.def -l bin/dinput8.lib
	clang $(CFLAGS) $(WINFLAGS) -c src/probe-win.c -o bin/probe-win.obj
	lld-link /nologo /entry:start /subsystem:console /nodefaultlib /out:$@ \
	  bin/probe-win.obj bin/kernel32.lib bin/xinput1_4.lib bin/dinput8.lib

.PHONY: all clean
clean:
	rm -rf bin
