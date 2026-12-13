# Zircon

A disc-only console OS for PCs. Insert a disc and it plays: Zircon installs the game from the
disc the first time, then starts it from internal storage whenever that disc is in the drive.
There is no library, no store and no game picker. Saves go to a memory card you can pull out and
carry to another console.

Zircon boots straight into its own shell (no desktop, no login) and is driven with a gamepad. It
is an immutable Fedora bootc image: the system is read-only and updates replace it as a whole.

**Status: early.** It runs on its author's living-room PC and plays real games from discs, but
it has seen very little other hardware. Expect rough edges, and read the warnings below before
installing it anywhere.

## What it does

- **Discs.** A disc is a folder layout (`opendisc.toml`, `game/`, `art/`) on any medium the
  console can read: a Blu-ray, DVD or USB drive. `docs/disc-format.md` is the format;
  `opendisc/tools/opendisc-maker` builds and checks discs from your own copy of a game.
  `docs/making-a-disc.md` walks through making one.
- **Games.** Linux games and Windows games (through Zircon's own build of Wine with DXVK and
  vkd3d-proton). A game must run from its own folder, offline.
- **Memory cards.** A USB drive formatted by the console. Saves are written pull-safe, with a
  history you can go back in. Without a card, saves stay on the console.
- **Video discs.** Its own player for Open Video Discs (`docs/video-format.md`).
- **In-game panel.** Frame limit, scaling filter and sharpness per game, a performance overlay,
  controller remapping, mouse mode for games that need a pointer.
- **Updates.** Signed system updates from a USB drive (or, if you switch it on, over the
  network). An update that doesn't start is rolled back.

## Hardware

- An x86-64 PC with UEFI. Development happens on AMD (Zen 3, Radeon RX 9070 XT); Intel and
  NVIDIA are untested. arm64 images build but are much less tested.
- A GPU with a Vulkan driver in Mesa.
- A gamepad. Nothing on the console needs a keyboard.
- An internal drive that Zircon may erase completely.

## Warnings

- **The installer erases the drive you choose.** All of it, with whatever was on it.
- **It is not a general-purpose OS.** There is no desktop, no package manager and no way to
  install software other than a system update.
- **You bring your own games.** Zircon ships no games, no keys and nothing that decrypts
  anything. Discs are made from copies you own.

## Build an installer

Needs podman and QEMU (the image is assembled in a build VM, so no root is needed on your
machine).

```sh
# 1. Your own signing key: the console only accepts system updates signed with it.
cargo run --release -p zircon-repo -- keygen --name "Your Name"
#    put the public half where the image build reads it, in place of the author's key:
#    packaging/image/system-keys/   (see the README there)

# 2. The installer image (first build is long: it compiles Wine)
packaging/image/vm-build.sh installer

# 3. Write it to a USB drive (this erases that drive)
sudo dd if=packaging/image/output/x86_64/installer/zircon-installer.img of=/dev/sdX bs=4M conv=fsync status=progress
```

Boot the PC from the drive, choose the internal drive on screen and hold A. Details, other
image kinds and updates: `packaging/image/README.md`.

An image built with the author's `owner.pub` accepts only the author's updates, so build with
your own key unless you mean to follow those.

## Develop

```sh
cargo build --release
cargo test --workspace
cargo clippy --workspace --all-targets
```

The shell needs a Vulkan driver at run time; the video player needs libmpv. Windows games need
Zircon's Wine (`packaging/wine`; `ZIRCON_WINE` and `ZIRCON_WINE_PREFIX` say where it is, see
`docs/zircon.md`).

Try the console without hardware, with folders standing in for drives:

```sh
tests/test-kit.sh                       # builds the disc maker and the conformance kit in target/
target/release/zircon play --media-dir /tmp/media --windowed
target/release/zircon media check target/kit/valid/shell-linux
```

On a console with remote debugging switched on (a drive with your SSH public key as
`zircon-debug.pub`, confirmed on screen), `scripts/dev-push.sh HOST` builds the shell and puts it
in use over SSH in about a minute, without building an image. See "Debug mode" in
`docs/repository-format.md`.

## Tests

Every game or window test runs in a headless gamescope (`tests/headless.sh`), muted. They need
a C compiler and SDL3 for the protocol test game (`tests/test-kit.sh`), `ZIRCON_WINE` and
`ZIRCON_WINE_PREFIX` for the Windows tests, udisks2, and for some a virtual gamepad
(`/dev/uinput`; those pads reach your desktop session while they exist).

| Script | What it checks |
| --- | --- |
| `stage1-exit-test.sh` | the CLI drives the protocol game; the protocol's failure rules |
| `stage2-exit-test.sh` | sticks, cards, pulls and saves through udisks2 |
| `stage3-session-test.sh` | a whole session with a gamepad, in the shell |
| `install-test.sh` | installs from a disc, fast second insert, cancel, delete |
| `conformance-test.sh` | the conformance kit's checklist, one PASS/FAIL per item |
| `windows-disc-test.sh` | a Windows game in Wine, with the writable layer and the cache folder |
| `video-test.sh`, `updates-test.sh`, `power-test.sh`, `system-update-test.sh` | video discs, update drives, sleep and shutdown, system updates |
| `tests/uiwalk OUTDIR` | walks every screen of the shell and pictures it (`walk problems: 0`) |

Not-run is not a pass: a test that can't run says so and fails.

## Layout

```
opendisc/                 the disc code: crates (protocol, media), the game SDK, the disc maker
                          and the conformance discs
backend/saves/            save staging and pull-safe sync to memory cards
backend/media/            drive detection (udisks2) and update drives
backend/launch/           choosing a launch entry, Wine, running and quitting a game
backend/install/          installing games from discs
backend/console/          the console logic the shell draws: insert, install, play, save, eject
backend/input/            the input service: virtual gamepads, remapping, mouse mode
backend/updates/          signed update packages: themes, system images
backend/cli/              the `zircon` CLI: a text-mode console, and the root helpers
ui/                       zircon-ui: the shell (iced), with gamepad input
video/player/             zircon-video: the player for Open Video Discs
video/player-kit/         what a video player shares with the console
tools/zircon-repo/        makes and signs update drives
packaging/image/          the bootc image, the installer, systemd units
packaging/wine/           Zircon's Wine build
tests/                    the test scripts, their small test games (media/) and the UI walker
scripts/                  tools run by hand: dev-push.sh, dev-gamescope.sh
docs/                     the formats (disc-format.md, console-protocol.md, video-format.md,
                          disc-kits.md, repository-format.md), how Zircon works (zircon.md),
                          the look (ui-design.md, themes.md)
```

## Licence

Zircon is free software under the GNU General Public License, version 3 or (at your option) any
later version. See `LICENSE`.

Two parts are under the MIT or Apache 2.0 licence instead (your choice of the two), so that any
game may use them: the game SDK (`opendisc/sdk`) and the protocol crate it is built on
(`opendisc/crates/protocol`). Their licence texts are in those folders.

The bundled Open Sans fonts are under the SIL Open Font Licence (`ui/assets/fonts/OFL.txt`).
