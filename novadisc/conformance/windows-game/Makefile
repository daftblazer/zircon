# Builds the Windows test game, bin/windows-game.exe, with clang and lld (no MinGW, no C library:
# only kernel32, advapi32 and user32, through import libraries made from the .def files).
CFLAGS ?= -O2
CFLAGS += --target=x86_64-pc-windows-msvc -ffreestanding -fno-builtin -fno-stack-protector \
          -mno-stack-arg-probe -Wall -Wextra -Werror

bin/windows-game.exe: src/windows-game.c src/kernel32.def src/advapi32.def src/user32.def
	@mkdir -p bin
	llvm-dlltool -m i386:x86-64 -d src/kernel32.def -l bin/kernel32.lib
	llvm-dlltool -m i386:x86-64 -d src/advapi32.def -l bin/advapi32.lib
	llvm-dlltool -m i386:x86-64 -d src/user32.def -l bin/user32.lib
	clang $(CFLAGS) -c src/windows-game.c -o bin/windows-game.obj
	lld-link /nologo /entry:start /subsystem:console /nodefaultlib /out:$@ \
	  bin/windows-game.obj bin/kernel32.lib bin/advapi32.lib bin/user32.lib

.PHONY: clean
clean:
	rm -rf bin
