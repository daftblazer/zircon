# Appliance image (stage 8)

An immutable bootc OCI image that boots straight into the console: no desktop, no login. Write it
to a USB stick or SD card and boot any x86-64 PC or UEFI arm64 board from it (like Rocknix), or
install it to internal storage with the installer stick (below). It is the OS only: plain Fedora bootc on every CPU.

## Build

Needs podman (`sudo pacman -S podman` on CachyOS). The image builds as you (rootless);
bootc-image-builder runs as a privileged container through sudo, so `raw` and `iso` copy the image
into root's storage first and ask for your password (once, at the start). To build them
unattended and without sudo, `packaging/image/vm-build.sh iso|raw` runs bootc-image-builder in a
build VM (Fedora Cloud under QEMU as you, made on first use, stopped after each build).

    packaging/image/build.sh        # the OCI image only: localhost/zircon:<arch>
    packaging/image/build.sh raw    # + output/<arch>/image/disk.raw, for a stick or SD card
    packaging/image/build.sh iso    # + output/<arch>/bootiso/install.iso, to install to internal storage
    ARCH=aarch64 packaging/image/build.sh raw   # the same for arm64 boards, on an x86 machine

Another CPU's image builds under qemu-user emulation (`qemu-user-static-binfmt` on CachyOS); it
works the same but compiling the shell takes much longer.

The first build downloads the base image and RPM Fusion's release packages, builds Zircon's Wine
with DXVK and vkd3d-proton from pinned source (`packaging/wine/Containerfile`, its own image
`localhost/zircon-wine`, x86_64 only; long the first time, cached afterwards) and compiles the
shell, the CLI and the video player inside the base image, so they link against its own SDL3 and
libmpv. Nothing in the image comes from a game store.

## Installing to internal storage

The installer is its own USB image (no anaconda, nothing to type; a gamepad drives it). It boots
into Zircon's install screen: choose an internal drive (the screen says what is on each one:
SteamOS, Windows, empty...), hold A for two seconds to erase it and install, and when it says so,
remove the stick and press A.

    packaging/image/vm-build.sh installer     # output/x86_64/installer/zircon-installer.img
    sudo dd if=packaging/image/output/x86_64/installer/zircon-installer.img of=/dev/sdX bs=4M conv=fsync status=progress

The image is a GPT disk (UEFI only; Secure Boot works with Fedora's signed shim): an EFI partition
with the installer's kernel, and one ext4 partition holding the installer's root (a squashfs,
started live by dracut) and the system to install as an OCI folder, once. The installer's root is
the same image without Wine. `tests/qemu-installer-test.sh <image>` tests it in QEMU
with key events only.

## Write it to a stick

    lsblk                                     # find the stick, e.g. /dev/sdX (not a partition)
    sudo dd if=packaging/image/output/x86_64/image/disk.raw of=/dev/sdX bs=4M conv=fsync status=progress

Boot from it (the firmware's boot menu; Secure Boot works with Fedora's signed shim). On first boot
the root partition grows to fill the stick (`zircon-grow-root.service`); installed games, saves
and settings live under `/var/home/zircon`. The boot stick itself is never treated as a
cartridge or card: games and memory cards go in other ports.

A fast USB 3 stick or an A2 SD card matters: everything the console reads comes off it.

## What's in it

| Piece | Where |
| --- | --- |
| Base | `quay.io/fedora/fedora-bootc:44` (x86_64 and aarch64) + RPM Fusion: full ffmpeg; VA-API drivers on x86 (AMD `mesa-va-drivers-freeworld`, Intel `intel-media-driver`) |
| Session | `zircon-session.service`: gamescope, or cage where the GPU has no display outputs (Arm boards), on tty1 as the `zircon` user, restarted on crash |
| UI, CLI | `/usr/bin/zircon-ui`, `/usr/bin/zircon` |
| Players | `/usr/lib/zircon/players/zircon-video` (a Blu-ray player is an external program installed in `<data>/players`) |
| Windows games | `/usr/lib/zircon/wine`: Wine, DXVK, vkd3d-proton (versions in its `versions.toml`, pinned in `packaging/wine/Containerfile`); `/usr/lib/zircon/wine-prefix`: the template each game's own prefix is copied from (`packaging/wine/make-prefix.sh`) |
| Themes | `/usr/share/zircon/themes` |
| Power | `--appliance`: Power off (insert screen), Restart and Power off (Settings); the power button powers off; every sleep or shutdown saves the game first (logind delay lock, `InhibitDelayMaxSec=20`) |
| Console user | `zircon` (uid 1000, sysusers), logged in on tty1, no password; polkit lets it mount drives and power off without asking |
| MakeMKV | `sg` loaded at boot (`/usr/lib/modules-load.d/zircon.conf`) |

Nothing updates itself over the network: bootc's and rpm-ostree's update timers are masked.

## Arm64 boards (Orange Pi 5)

The aarch64 image boots any arm64 board with UEFI firmware the same way as a PC: GRUB, rollback
and system updates are unchanged. On the Orange Pi 5 (RK3588S) that is EDK2-RK3588
(github.com/edk2-porting/edk2-rk3588, `orangepi-5_UEFI_Release_*.img`) in the SPI flash:

- Write it to the SPI flash from any Linux booted on the board (e.g. Armbian on an SD card):
  `dd` the image, padded to the flash size with 0xFF, to `/dev/mtdblock0`, then `cmp` it back.
  An old U-Boot left in the SPI flash (from an NVMe Armbian install) starts first and never runs
  the firmware on an SD card, so overwrite the flash rather than booting EDK2 from SD.
- In its setup (Esc at the splash): Device Manager → Rockchip Platform Configuration →
  ACPI / Device Tree → Config Table Mode = **Device Tree** (Mainline device tree, the default).
- Then write `output/aarch64/image/disk.raw` to an SD card and boot without anything else
  bootable attached. Video decodes on the CPU there for now (no VA-API on the RK3588).

## Testing it

Tested so far (2026-11-06, in QEMU and on the maintainer's desktop GPU; the maintainer also ran it from a USB
stick on his Steam Machine; these notes predate the move to plain Fedora bootc):

- Booted from the raw image attached as a USB stick: first boot creates the `zircon` user,
  grows the root partition to fill the drive (15 GB image on a 32 GB disk), and reaches
  graphical.target in 8-14 s.
- The boot stick (udisks reports it `HintSystem: false`, like any stick) is never mounted or
  reported; a second stick with a cartridge is (`zircon media watch`).
- A system update offline: `bootc switch --transport oci-archive <file>` staged the new image in
  8 s; it booted, and the old one stayed as the rollback.
- The image's own session (cage + shell) draws the insert screen on a real GPU, headless through
  podman: `podman run --device /dev/dri ... -e WLR_BACKENDS=headless -e WLR_RENDERER=gles2
  /usr/libexec/zircon/session`, screenshot with `grim`. The screen mode cage picks, and the
  Arm boards' split display/GPU, need real hardware.

To look inside a VM or a test console without changing the image, pass an SSH key as a systemd
credential and a unit that installs it, e.g. in QEMU:
`-smbios type=11,value=io.systemd.credential.binary:ssh.authorized_keys.root=<base64 key>`, plus
`systemd.extra-unit.<name>.service` and `systemd.unit-dropin.multi-user.target` (with
`Wants=<name>.service`) credentials: this image doesn't apply `ssh.authorized_keys.root` by itself.
`journalctl -u zircon-session` has the UI's log.

## System updates

Update drives are always signed, but only so a damaged file is caught: any Zircon takes any
intact update after asking (and after the update PIN, when one is set in Settings > System).
`build.sh update` signs with the one key in `~/.config/zircon-repo`, making one the first time
(`--key` picks another). For each new version:

    packaging/image/build.sh update /run/media/$USER/UPDATES/updates

Plug the drive into the console: it asks "Install a system update?", stages it, restarts, and
keeps the new system once its insert screen is drawn, or rolls back to the previous one after
2 minutes. A new system that never boots far enough (a bad kernel or initramfs) gets 3 starts
from GRUB (`zircon_tries` in grubenv, `files/usr/lib/zircon/grub-custom.cfg`), then GRUB
boots the previous one and the boot check makes that the default again. Tested end to end
without root by `tests/system-update-test.sh` (stand-in bootc and bootloader).

Tested in QEMU (2026-11-06): `zircon system stage` with a signed drive staged an image with no
init (`rm /usr/lib/systemd/systemd`) in a minute and set the counter, with `/boot` staying
read-only outside the helper. It failed three times, restarting by itself each time, and GRUB
booted the previous system on the fourth start. The boot check made that the default, cleared
the counter and wrote "The system update to … didn't start, so the console went back to …";
the next boot started the previous system normally. The image's kernel arguments came along with
a plain `bootc switch`.

## Not built yet

- **Exit test** (spec): a mini PC boots from power-on to the insert screen in under 15 s and
  survives a failed update by rolling back.
