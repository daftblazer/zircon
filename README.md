# Shard

A small Linux for the Retroid Pocket 6 that powers on straight into one game. Early work: so far it is an SD card that
shows a test picture, writes a log to the card and switches off. It has no driver for the internal storage.

    git submodule update --init
    make                      # output in build/, or SHARD_OUT=/absolute/path
    tools/image-check.sh      # checks build/images/shard-sd.img

The card starts from OpenABL's boot menu (Volume Down at power-on, *Boot entries*).

- `external/`: Buildroot configuration, device tree, kernel options and patches
- `shard-init/`: the startup program (Rust, PID 1)
- `tools/kernel-config.sh`: remakes `linux.defconfig` from `linux.fragment`
- `tools/dt-drivers.py`: enabled devices the kernel has no driver for

Shard's own code is GPL-3.0-or-later; the kernel patches are GPL-2.0.
