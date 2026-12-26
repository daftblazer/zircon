# Zircon on a handheld

The system for the Retroid Pocket 6: a small Linux that powers on straight into the one game it holds, with Zircon's
interface over it. The interface, launching, saves and the game SDK are the console's own code (`../ui`, `../backend`,
`../novadisc`); this folder holds only what the device needs. Parts of it still carry the system's first name, Shard.

    git submodule update --init
    make toolchain            # output in build/, or SHARD_OUT=/absolute/path
    make interface            # Zircon's interface for this device
    make
    tools/image-check.sh build

- `external/`: Buildroot configuration, device tree, kernel options and patches
- `shard-init/`: the startup program (Rust, PID 1): screen, sound, buttons, power, sleep, the USB link
- `tools/interface.sh`: builds the interface with Buildroot's compiler
- `tools/kernel-config.sh`: remakes `linux.defconfig` from `linux.fragment`
- `tools/rp6*`: talk to the running device over USB, start a build from memory, back up, install

The kernel changes nothing on the internal storage outside its own `zircon-*` partitions. Zircon's code is
GPL-3.0-or-later; the kernel patches are GPL-2.0.
