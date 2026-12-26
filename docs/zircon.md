# How Zircon does it

Zircon is one implementation of the NovaDisc standards (`docs/`): a disc-only console
OS. The standards say what is on a disc and what a player must do with it; this file says how
Zircon does it: what the standards leave to the player.

A disc is the only way to start a game: there is no library and no game picker. A game starts when
its disc is in the drive, and pulling the disc stops it.

## No scorekeeping

Zircon is played like a cartridge console, for fun, not to keep score. The console never counts,
tracks or shows anything about how you play:

- no play time, no "last played" or "recently played" lists, no play streaks;
- no achievements, trophies, completion percentages or progress bars of the console's own (a game
  may still show its own inside the game);
- no badges, reminders or nudges to keep playing or to finish a game.

A game can sit paused for hours and nothing notices. The only date Zircon shows is when a save was
written, in the Save manager, because it tells saves apart. This holds for every screen, theme,
overlay and the quick dock; a feature that needs any of the above is out.

## What happens when a medium goes in

1. `zircon-media` (udisks2, or a watched folder in development) mounts it and the standard's
   `classify` says what it is, looking at the filesystem root only: a game disc (`novadisc.toml`),
   a memory card (`card.toml`) or none (ignored: an ordinary
   stick never starts anything). An update drive (`updates/*.hpkg`) is Zircon's own
   third kind. The boot drive is never a medium.
2. A game disc whose manifest can't be used is refused with the standard's reason on screen
   (made with the experimental format 0, needs a newer player, or what is invalid in it).
3. Otherwise Zircon picks a launch entry, installs the game if this disc isn't installed yet,
   and starts it.

A disc's pictures (title, backdrop, label) are big files on a slow drive, so each is read once,
before the copy starts, and what is made of it is kept, shrunk, in `<cache>/ui-art`. "Reading the
disc" stays up until they are there (10 s at most), so the disc's screen comes in whole.

**A disc that is in when the console starts** plays at once (Settings > System can make it wait on
the home screen). Drives appear one by one at start-up, and a memory card may come after the disc:
when a card was in the last time the console ran, the game waits up to 15 s for one
(`STARTUP_CARD_WAIT`) instead of starting with its saves on internal memory.

## Launch entries

Zircon runs the entries of the platforms it has (`backend/launch/src/plan.rs`): an entry for its
own platform first (`linux-x86_64`, run directly on the host), then `windows-x86_64` (in Zircon's
own Wine); each group in manifest order. `linux-aarch64` and `linux-riscv64` never run here. A
Zircon built for ARM (a handheld, below) runs `linux-aarch64` entries and nothing else. When no entry can run, the
screen says what the disc offers ("This console can't run this disc. It offers: Linux aarch64").

The working directory is the folder holding the program, inside the installed game folder.

## Linux games

A Linux game is started directly on the host, on the libraries the image ships: no container, no
runtime. A game that needs more brings it in its own folder (`disc-format.md`). The save folder is
its home, the cache folder its `XDG_CACHE_HOME`. A game is a process group, found again by an
environment tag.

## Windows games and Wine

A Windows game runs as `<wine>/bin/wine <game>.exe` in Zircon's own Wine build, which the image
ships in `/usr/lib/zircon/wine` (`ZIRCON_WINE` says where else; the tree's `versions.toml` names
the Wine, DXVK and vkd3d-proton versions). It comes with a template prefix in
`/usr/lib/zircon/wine-prefix` (`ZIRCON_WINE_PREFIX`).

- The Wine prefix is the game's own, in its cache folder (`<cache>/<id>/prefix`): a copy of the
  template (`cp -a --reflink=auto`, instant on a reflink file system), made at the first play. The
  copy carries a marker, `zircon-wine.toml`, a copy of the tree's `versions.toml`; when a later
  image brings a different one, `wineboot -u` brings the prefix up to date before the game starts.
  Its `build` number counts up when Wine is built differently at the same versions.
  A cleared cache is made again.
- The Windows user is `player`. Its folder (`C:\users\player`) is `<save>/windows`, so what games
  keep there rides the save onto the card. Its temp folder stays in the cache, and links Wine makes
  inside it are skipped by save syncs (a save sync copies plain files and folders only). The user
  registry is copied between the prefix and `<save>/user.reg` around each run (a registry saved
  when the user was still called `steamuser` is read as `player`'s). `USER` and `LOGNAME` are
  `player` too.
- Direct3D is DXVK and vkd3d-proton: their libraries sit in the prefix's system folders and the
  launcher's `WINEDLLOVERRIDES` makes Wine load them, so no saved registry can switch them off.
- Movies inside games (WebM, MP4, AVI, WMV) play through Wine's own media libraries: FFmpeg opens
  most of them, and GStreamer opens WebM and decodes H.264, WMV and AAC.
- The game folder is a writable layer over the installed game: what the game writes next to its
  `.exe` lands in `<save>/game-dir` and rides the save; the install and the disc are never written.
- Shader caches (DXVK, vkd3d-proton: `DXVK_STATE_CACHE_PATH`, `DXVK_SHADER_CACHE_PATH`,
  `VKD3D_SHADER_CACHE_PATH`) stay in `<cache>/<id>/shaders`, off the card. Deleting a game's
  install removes its cache folder (prefix and shader caches) and its working saves, unless they
  hold saves not yet on a card.
- `WINEDEBUG=-all` unless set, `WINEFSYNC` and `WINEESYNC` unset (ntsync is Wine's own), the Mono and
  Gecko installers off (`WINEDLLOVERRIDES=mscoree,mshtml=d`).
- Quit sends the close to the game's windows first, then signals (see "Quitting a game"); when the
  game's processes are gone, `wineserver -k` ends Wine's helpers and flushes the registry.
- There is no store client: a game that needs one running doesn't run; games that run from
  their own folder do.
- A Windows entry with `protocol = 0` runs as a plain program: its arguments would need Wine path
  mapping, which Zircon doesn't do yet.

## Plain games and the console protocol

A launch entry without `protocol` is an ordinary program. Zircon starts it with no arguments and
gives it what a PC would: the save folder is its home (`HOME`; `XDG_DATA_HOME`, `XDG_CONFIG_HOME`
and `XDG_STATE_HOME` inside it), `XDG_CACHE_HOME` is its cache folder. Whatever it writes under its
home is its save and goes to the memory card. It counts as playing once its **first window** maps
on the compositor's X display (not a window that existed before, not a tiny helper window), or
after 180 s without one. Pause stops the game's processes (`SIGSTOP`, found by an environment tag
because Wine starts its programs in sessions of their own) and syncs its saves; quit is
"Quitting a game" below; reset is quit and start again. A game that exits with status 0
by itself ended normally (the player chose Quit in the game). The default card is used: the first
inserted, else internal memory. Such a game can't ask which card to use.

A launch entry with `protocol = 0` speaks the console protocol (`docs/console-protocol.md`):
Zircon starts it with `--game-dir --save-dir --cache-dir --config --control` and
`NOVADISC_PROTOCOL=0`, then does pausing, card choice and save slots as the document says.
The game folder it is given is the installed one; the config file carries the console's
language as `locale.language`.

### Quitting a game

A game without the SDK is quit the way SteamOS's "Exit game" does it (Steam's `CProcessKill`,
`backend/launch/src/quit.rs`), with no knowledge of the game; every step ends early once all the
game's processes are gone:

1. The top-level X windows whose `_NET_WM_PID` is one of the game's processes get a
   `WM_DELETE_WINDOW` message, as the close button sends it (Wine turns it into `WM_CLOSE`, SDL
   into a quit event); wait 2000 ms. With no such window this step is skipped.
2. `SIGINT` to every process of the game; wait 1000 ms.
3. `SIGTERM`; wait 1000 ms.
4. `SIGKILL`.

A Windows game then gets Wine's server a moment to save the registry before leftover Wine
processes are ended. The quit reports the strongest signal it needed; a game that left at the
window close needed none and counts as a clean quit. A game with the console protocol gets
`quit` first and, as the protocol says, `SIGTERM` after 5 s and `SIGKILL` 2 s later.

## Installs

The first time a game disc goes in, Zircon copies `game/` to `<data>/installs/<id>/game/` with an
"Installing..." screen and progress, then plays from there. The install is marked complete
(`install.toml`) only when every file is in, with a **fingerprint** of the disc: a hash of the
manifest's bytes and every `game/` path and size (no file is read to make it). A later insert with
the same fingerprint starts at once and reads no game file from the disc; another fingerprint (a
reburn, a patched disc of the same game) installs again over the old one.

- A failed install is discarded: a read error from the disc names the problem on screen and leaves
  nothing behind, and so does a disc pulled during the copy. A copy under `<id>.partial` that a
  power cut left is removed at start-up. An earlier complete install stays until a new one is
  complete.
- Programs (ELF files, `#!` scripts) get their executable bit back: discs carry none. Other files
  are plain read/write.
- A game in **parts** ("Parts" in disc-format.md) is put together in `<id>.partial`: each part the
  chosen platform needs is copied, or unpacked with `unsquashfs`, into a folder of its own, checked
  (only files and folders, no more bytes than its `size`) and then moved into the game. A build
  that can't work (a file in two parts, no program) is discarded whole.
- A **set** of discs goes in in any order. When a disc's parts are in, the home screen asks for the
  lowest disc still missing (a disc already in another drive goes on by itself). `set.toml` in
  `<id>.partial` says which parts are in: a pulled disc, "Not now" (B) and a restart cost only the
  part that was being copied, and inserting any disc of the set goes on from there. While a disc is
  asked for, one of the same game with another manifest is refused; otherwise it starts over.
  Storage lists an unfinished set too, and can delete it.
- The fingerprint of a game in parts is a hash of its manifest without `disc`, plus the platform,
  so any disc of the set starts it. A game on one disc also counts its parts' files.
- Room: the install is refused ("not enough room") unless 2 GiB stay free after it (for a
  set: after all of it).
- Settings > System > Storage lists the installs (title, size) and deletes one after a confirmation. A
  game being played can't be deleted. The disc installs it again.
- The disc stays the only way in: an installed game doesn't start without its disc.
- Lean discs carry no hashes, so installs are not verified beyond the drive's own error
  correction: a damaged disc shows up as a read error while copying.

## The Windows layer

Many Windows games write next to their `.exe`, and an install must stay as the disc made it. A
Windows game's folder is a FUSE overlay (`backend/install/src/overlay.rs`): the install is the
read-only lower layer; changes go to `<save>/game-dir/` (upper), so they travel with the save on its
card. A lower file that is only read is read through; one opened for writing, truncated or changed
is copied up first. A file or folder the game deletes is recorded in `<save>/game-dir.deleted`
(a plain text file, not device-file whiteouts, so the save stays plain files). A lower folder can't be renamed (`EXDEV`).

## Cards and save sync

A game writes to a staging folder on the console (`<data>/staging/<id>/slot<n>/`); the console
writes it to a memory card in the standard's layout (`saves/<id>/save/`, `history/`, `meta.toml`;
the order of "Writing saves to a card", fsync at each step, and repair of an interrupted write
before anything is read). A game's `saved` is written to the card once the game has sent none for 5 s
(`SAVE_QUIET`), and while saves keep coming at most once per 30 s (`SAVE_MAX_INTERVAL`); staging
is on the console's disk, so a delayed write loses nothing. The card is written at once when the
dock opens or any other input arrives, when the game quits or crashes, when a slot gives up
its card, and before the answer to a game's card question is applied. Plain games sync when the
game is paused and when it ends. Internal memory is a card that is always there.
Pulling a card mid-game pauses the game until a card is back or the player chooses internal
memory; saves that can't be written stay on the console (staging is marked unsynced) and are
written when the card returns. With one card inserted (or none) a game's `choose_card` is answered
at once; with several the game asks the person itself (`cards`, `pick_card`), and the loading
screen steps aside if it does so before `ready`. Card slots 2 and up (several players) work as in the
protocol document.

**Internal storage off** (Settings > System): internal memory is no place for a game's saves. It is
left out of the lists games get and of the question after a card was pulled, and a game started
without a card is installed, then waits on the home screen and starts when a card goes in. The save
manager still shows internal memory, so what is there can be moved to a card. Reinstalling the
system erases internal memory; that is what the setting is for.

**Renaming a card:** X on a card in the save manager opens the on-screen keyboard
(`ui/src/screens/keyboard.rs`). The name goes into the card's `card.toml` (24 characters at most,
everything else in the file stays) and is what games show.

### Memory cards are btrfs, saves keep their history

`backend/saves` implements the standard's btrfs cards with btrfs's own ioctls (no `btrfs`
program). `save/` is a subvolume. A write snapshots `save/` as `save.tmp/`, makes it equal to
staging (files that did not change are not touched, so their extents stay shared with the old
version), renames it to `save.new/`, moves the old `save/` to `history/<last_played>/` (a
read-only snapshot, so history costs only what changed), renames `save.new/` to `save/`, writes
`meta.toml` and `syncfs`. Everything on a card is `0777` / `0666`.

- **History.** After each successful write Zircon keeps the newest entry plus the last entry each
  earlier play session pushed into history (a session is one launch of the game; an entry's session
  is the one whose write replaced it), at most 10 entries (`HISTORY_KEEP`), and deletes the rest.
  A game reporting `saved` every few seconds therefore leaves one entry per session, not a minute of
  near-identical versions. The session of each entry is recorded in `history/.zircon-sessions.toml`
  (Zircon-only bookkeeping, not part of the standard: other players ignore names that aren't
  history entries; without it every entry counts as its own session). The save manager's "Earlier saves"
  lists them, newest first; "Restore" writes the entry as a new save through the same steps, so the
  save it replaces goes to `history/` too. A name that would not be the newest is moved to one
  second after the newest entry, so names stay in the order versions were replaced.
- **Copying and moving** a save between locations copies `save/`, `meta.toml` and the icon; history
  stays with its card. Deleting a save deletes its history.
- **Internal memory** lives on the root filesystem, which is ext4 today. There the same folders are
  plain directories and a version is a full copy (a reflink copy where the filesystem has them);
  history and restore work the same. A *memory card* that is not btrfs is refused: no save is
  written, the save stays on the console as unsynced.
- **Formatting.** A `card.toml` on a drive that is not btrfs (or `format = 0`, the old exFAT card)
  is not a memory card: the console says "This card needs formatting" and the save manager's last
  column ("Format a drive") lists it. A card to repair is formatted in place (udisks2's
  `Block.Format` with `btrfs`, `take-ownership` and the label "Memory Card"; then the console mounts
  it and writes `card.toml` (format 1) and `saves/`).
- **Formatting any USB drive.** The same column also lists every removable USB drive as a whole
  device, whatever is on it: a blank stick, a live-system installer (iso9660, read-only), another
  system's disk. udisks2 reports it as a `Drive` on the USB bus, not optical, with media, whose
  whole-disk block device is neither `HintSystem` nor `HintIgnore` and not on the drive the system
  booted from (`backend/media/src/udisks.rs`, `usb_drives`). The list shows the drive's make and
  model, its size and what is on it ("Bazzite (iso9660)"; "Nothing on it" when blank). "Erase and
  format" (after the same warning, which names what will be lost) unmounts every filesystem on the
  drive, writes a new GPT partition table (`Block.Format` `gpt`), creates one partition over all of
  it and formats that as above (`PartitionTable.CreatePartitionAndFormat`, then the card files).
  Drives that already are memory cards are not listed twice. A plain stick without a filesystem,
  or one with a read-only one, is no longer ignored here; it still isn't a medium for games.
  In development (folder media) nothing can be formatted and any filesystem works as a card; a
  folder with a `usb-drive.toml` (`model`, `size_bytes`, `contents`) stands in for a whole drive in
  the list (the UI walk uses them).
- **What works without root on btrfs** (tested on a udisks2-mounted loop device and on a plain
  btrfs home): creating a subvolume or a snapshot of one (`SUBVOL_CREATE_V2`, `SNAP_CREATE_V2`,
  write access to the parent folder is enough), renaming subvolumes, setting and clearing the
  read-only flag (`SUBVOL_SETFLAGS`, owner only). What does not: `SNAP_DESTROY` without the
  `user_subvol_rm_allowed` mount option. Deleting a subvolume is done the other way: clear the
  read-only flag, delete its contents, `rmdir` the empty subvolume. A card owned by another user
  id (taken to another system) can still be written, but its history entries stay writable if the
  flag cannot be set; the next repair by the owner locks them.
- **Repair** follows the standard's table, including making a writable subvolume in `history/`
  read-only again. Reading a game's saves (the save manager, loading a save) repairs first.

## Display and sound settings

**Settings > Display** (`backend/console/src/display.rs`, `av.rs`; `ui/src/screens/settings.rs`).
The console reads the connected HDMI or DisplayPort connector's real modes from the kernel
(`DRM_IOCTL_MODE_GETCONNECTOR` on `/dev/dri/card*`, found through `/sys/class/drm`; no root needed).
Interlaced and double-scan modes are left out and each size and (integer) refresh rate is listed
once. The screen has Resolution (Automatic or a size), Refresh rate (the rates the size has),
Variable refresh rate (On/Off) and Apply. Automatic is today's behaviour: gamescope picks. It is
only offered when no game is running (the console refuses an apply with a game up).

Applying writes `<data>/display.conf` (`width=`, `height=`, `refresh=`, `vrr=1`; no file means
Automatic with VRR off) and the session script (`packaging/image/files/usr/libexec/zircon/session`)
reads it when it starts gamescope: `-W <w> -H <h> -r <hz>` and `--adaptive-sync`. What gamescope
does with them (checked in its source): `-W/-H` are `--output-width/--output-height`, and under the
DRM backend `-r` (`--nested-refresh`) is passed to `init_drm` as the preferred refresh rate;
`setup_best_connector` then takes the first connector mode whose width, height and integer
`vrefresh` all match (0 matches anything), and falls back to the last or preferred mode when none
matches. That is why the choices come from the connector's own list with the kernel's integer
rate. With no file the command line is exactly the one it always was.

gamescope only reads the mode when it starts, so a change restarts the session: the console sends
`Ui::RestartSession`, the shell exits and `zircon-session.service` (`Restart=always`) starts
everything again. A change is a **trial**: before restarting the console stores
`<data>/display-trial.toml` (the previous setting, the new one, and how many times the console has
started with it pending). The next start asks "Keep this display mode?" with a 15 second countdown
(`DisplayKeep` in `ui/src/screens/simple.rs`; A keeps, B or the countdown running out goes back). Everything about the revert
is the console backend's, so it works with a black screen:

- the first start with a trial pending asks and counts the start; the countdown is a timer in the
  backend, not in the UI, and ends by writing the previous setting back and restarting;
- a start with the trial still pending (the console was power-cycled, the shell crashed) goes back
  at once without asking;
- if `display.conf` no longer holds the trial, the session script gave up on it (gamescope exited
  within 10 s of starting with the chosen options, so the script removed the file and started again
  without) and the console restores the previous setting;
- a disc that is in at start-up doesn't start under the question.

A line saying the mode went back (`display-notice.txt`) shows once after a revert. The state machine
is `display::startup_action`; its tests (and the gamescope arguments, the mode list parsing) are in
`display.rs` and `lib.rs`.

**Settings > Sound** (`sound.rs`, `Sound` in `ui/src/screens/settings.rs`). Volume is 0 to 100 % in steps of 5, applied at once
with `wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ N%` and read back with `wpctl get-volume`.
Channels (Stereo, 5.1, 7.1) switch the sound card's PipeWire profile for the HDMI output. `wpctl`
can set a profile (`wpctl set-profile ID INDEX`) but cannot list them, so the image carries
`pipewire-utils` for `pw-dump`: the device behind the default sink (`wpctl inspect
@DEFAULT_AUDIO_SINK@` names it) is dumped, and its profiles are matched by name
(`output:hdmi-stereo`, `output:hdmi-surround` for 5.1, `output:hdmi-surround71`, each with the
port's `-extraN` suffix: only the port in use is offered, and only channel counts the card has
profiles for). The console keeps both choices in `console.toml` (`volume`, `channels`) and applies
them at start-up once PipeWire answers, so they survive a restart whether or not WirePlumber
restores them itself (switching the profile rebuilds the output, so the volume is set again after).

**Test speakers** (`speakers.rs`) plays a sound from each speaker of the setup in use, one after the
other, and shows the speaker's name while it plays: A again, leaving the screen or changing Channels
stops it. The console writes one uncompressed file with the setup's channels (noise for the main
speakers, a 50 Hz tone for the subwoofer) and `pw-cat` plays it, so it takes the way a game's sound
takes. A name heard from another speaker is a receiver or cable mix-up.

## System update progress

`zircon system stage` (root helper) copies the update package off the drive (checking its
signature in the same pass), checks the image's own labels, then runs `bootc switch --transport
oci-archive --progress-fd <fd>`. It writes how far it is to `/run/zircon/system-update-progress`
(JSON: the step, "Copying", "Checking" or "Installing", and one fraction over all of them: copying
0 to 30 %, checking 30 to 35 %, installing 35 to 100 %; the shares are estimates from a 3.4 GB
update and may need tuning on the console), at most four times a second. The console polls it
while the helper runs and sends it as `Ui::Updating` (`step`, `fraction`); the `Updates` screen shows the
step's name, the package and one bar with a percentage.

bootc's progress (version 1.17.1; format from its `progress_jsonl.rs`) is JSON Lines on the given
descriptor: a `Start` event with the protocol version, then `ProgressBytes` (`bytes`, `bytesTotal`,
`steps`, `stepsTotal`, `subtasks`) and `ProgressSteps` (`steps`, `stepsTotal`) per task, camelCase
fields, tagged by `type`. The helper only uses `bytes / bytesTotal` (a total of 0 means unknown) and
`steps / stepsTotal`: byte progress fills the first 90 % of the Installing step and step progress the
rest, and the bar never goes back when a later task starts from zero. Lines that don't parse are
ignored, so a changed format makes the bar coarse, never fails an update. This format is from bootc's
source; it has not been seen from the binary on a real console.

## Discs an external player plays

Zircon plays games only and ships no film player. A small table (`backend/console/src/players.rs`)
names external players for discs recognised by their files: `zircon-bluray` for a disc with
`BDMV/index.bdmv`. It is used only when that program is installed, in `<data>/players`, next to the
console's binary or in `<prefix>/lib/zircon/players`. Such a player is started like a game that
speaks the console protocol, with the disc's root as its `--game-dir`. Without one, the console says
"Nothing installed on this console plays this disc".

## First boot

A console without `<data>/first-boot-done` shows a short keys-and-gamepad flow before the insert
screen (`ui/src/screens/firstrun.rs`: always the dark look with the white accent, as it must work before
any choice is made). Pages, one list each: **Language** (the console's language, a
Steam API name; the system locale's is preselected), **Time Zone** (about sixty places by region;
the system uses the chosen one at once; nothing looks up where the console is), **Display** (the first output
`wlr-randr` lists and its modes, to try another or continue; when the compositor can't list
outputs, as under gamescope, it says the display is set by the system and moves on), **Controller**
(a button press on a pad confirms it; the keyboard continues without one), **Network** (the
adapters from `/sys/class/net` and whether each has a link; it only reads state and contacts
nothing, and setting up a network is not built, so the only choice is to continue offline). Back
goes to the previous page. The last page writes the mark and shows the insert screen. A disc that
goes in during the flow takes over as usual (first boot then shows again at the next start).
`zircon play` (the text console) counts first boot as shown. The same Language list is in
Settings (`console.toml`, `language`), and the time zones are under Settings > System > Time Zone
(`timedatectl`, so the zone is the system's own setting).

## The home screen and Settings

The shell has one built-in look (`ui-design.md`; how it is built is in `themes.md`), dark or light
with a choice of accent colour. The home screen shows one glowing icon with a short label ("Insert
a disc", or the title of the disc that is in), the memory card's status and the clock. Start (Menu
or Tab on a keyboard) opens the menu: Settings, Save manager, Controllers, Eject disc and Restart / Power off
(Exit outside the appliance). Eject disc is always there: with no disc reported it still tells every
disc drive to eject, for a slot-loading drive without a button that holds a disc it can't read.

| Settings | What is in it |
| --- | --- |
| Display | resolution, refresh rate, variable refresh rate |
| Sound | volume, channels, speaker test |
| Controllers | players, test, layouts |
| Appearance | dark or light, accent colour |
| System | language, time zone, what a disc that is in at start-up does, save manager, storage, update PIN, remote debugging |
| Updates | install policy, check now, update address |

## Update media

Update drives are Zircon's own (`repository-format.md`): loose signed `.hpkg` files, in practice system images. Discs are never looked at for updates.

## Controllers

`zircon-input` (`backend/input`, a systemd service that starts before the console) owns every
physical gamepad and gives games virtual ones, as Steam Input does on SteamOS. It reads the real
pads through SDL3 (its gamepad database and PlayStation/Switch drivers give every pad one layout),
makes one virtual Xbox 360 pad per player on `/dev/uinput` (ABXY, bumpers, Back/Start/Guide,
stick clicks, two sticks, two analog triggers, D-pad as a hat) and forwards state as it arrives
(median 0.4 ms from the real pad's event to the virtual one, measured by `tests/input-test.sh`).
A game's rumble (`FF_RUMBLE`) goes back to the real pad. Player slots are stable: a pad that is
unplugged keeps its slot and its virtual pad, so the game never loses it, and a new pad takes the
lowest free slot. The service is its own process, so restarting the shell changes nothing.

The virtual pad is Steam's own id, `28de:11ff` (`zircon_input::VIRTUAL_*`), which SDL and Wine
already treat as an Xbox 360 pad. Every game's environment (`zircon_input::game_env`, set in
`backend/launch` for all launches) keeps it on the virtual pads:

- native games (SDL): `SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT=0x28de/0x11ff` (every other pad is
  ignored, whatever its id), `SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD=1` (SDL hides that id
  otherwise) and `SDL_JOYSTICK_HIDAPI=0` (no raw-HID drivers on the real pads);
- Windows games (Wine's winebus reads the same variables): the same ones (winebus's hidraw
  backend is not switched off yet: a Windows game may still see a real pad through it).

The shell reads the real pads (it owns Back + Start, and drives the quick dock) and ignores the virtual
ones (`SDL_HINT_GAMECONTROLLER_IGNORE_DEVICES`), or every press would count twice. What isn't
hidden: a game that opens `/dev/input/event*` or `/dev/hidraw*` itself, bypassing SDL and Wine,
still can.

### Layouts, mouse mode and the control socket

Between a real pad and its virtual one the service applies a layout (`backend/input/src/layout.rs`,
pure functions, unit-tested), kept in `layouts.json` in the service's state folder
(`/var/lib/zircon-input`, `StateDirectory=`; `ZIRCON_INPUT_STATE` for tests). It is on the
console, never on a memory card (the card format has no place for them).

- **Button layout**: Nintendo (the default) or Xbox, global, and a game may have its own. It applies to pads with Nintendo's letters
  (those SDL calls Nintendo: Pro, Joy-Con; else the vendor id: Nintendo, Retroid's handhelds): by the letters, A at the right confirms
  (A/B and X/Y swapped by position), or by the places of an Xbox pad. Zircon's own menus follow it too. On a handheld the running
  game's is a row of the in-game menu.
- **Per-game layout**, keyed by game id (`steam:413150`): any button to any other button or to
  nothing (`remap`; triggers and buttons convert both ways, analog triggers stay analog under their
  own role), stick **deadzones** (global, per stick, a game may override; inner, radial, the rest of
  the travel stretched to the full range). Remap names are the Xbox-shaped pad's, after the Nintendo
  swap. It applies while the game runs and follows edits made in the dock's Controllers screen at once.
- **Passthrough** (per game): the game reads the real pads itself (DualSense triggers, gyro). The
  launcher asks the service when the game starts; for a passthrough game the service takes its
  virtual pads away for the game's life (they come back at its end) and `game_env(true)` is empty
  (no hiding variables). It is decided at the start: editing the flag mid-game changes the next
  start. Mouse mode is off meanwhile (the game would see the pad too).
- **The dock button**: a short press (a tap, released within the mouse-mode hold time) of **Guide**
  (`ZIRCON_INPUT_DOCK_BUTTON=back+rb` replaces it in tests) sends the shell a `dock` event with
  the pad's slot; the shell opens or closes the quick dock. While it is open the shell tells the
  service (`dock {open}`) and every virtual pad shows nothing, as in mouse mode: the pad drives the
  dock, not the game. It lasts until the shell says it is closed or the game ends.
- **Mouse mode**: hold **Guide** for one second on any pad (`ZIRCON_INPUT_MODE_BUTTON=back+lb`
  replaces it: tests must not press Guide, a Steam client on a dev desktop would open). That pad
  drives a virtual mouse (`Zircon Virtual Mouse`, an **absolute** pointer over the whole output,
  so the service knows where it is; 28de:1200) instead of its virtual pad, which stays plugged and
  idle. Right stick: pointer (15 % deadzone, speed grows with the square of the push, up to 1.1
  screen widths a second, 250 Hz steps, same pixels per second sideways and up). Left stick:
  scroll wheel. A or RT: left click; B or LT: right click. Hold Guide again to leave. The Guide
  press that switched is not passed to the game. The pointer starts in the middle.
  `mouse.rs` has the motion.
- **Control socket** (`zircon_input::proto`): JSON lines on a unix socket,
  `$ZIRCON_INPUT_SOCKET`, else `/run/zircon-input/input.sock` (`RuntimeDirectory=`; mode 0666,
  a one-user console). Requests: `pads`, `status`, `subscribe`, `watch {slot}`, `game {id}`
  (lasts as long as its connection: the launcher holds it for the game's life, a crash ends it),
  `layout`/`set_layout`/`reset_layout {game}`, `settings`/`set_settings`, `swap_players {a,b}`,
  `mouse {slot,on}`, `dock {open}`, `screen {w,h}`. Every request gets `{"ok":true,...}` or
  `{"ok":false,"error":...}`; subscribers also get `pads` (name, kind xbox/playstation/nintendo/
  other, slot, battery percent, charging, mouse), `mouse`, `pointer` (0..1), `game`, `dock` (a tap of the dock button) and, for a
  watched pad, `state` (live buttons and sticks, before the layout, at most 60 a second). The
  service works with no client at all.
- **The UI** links to it (`ui/src/input_link.rs`), shows the Controllers
  screen (Settings, and the quick dock's "Controllers"): players by order with name, kind
  and battery, move up/down, a live test view, Nintendo layout, deadzones; in a game also the
  layout editor (each button's role, passthrough, reset). Without the service it says so.
- **Overlay** (a second window of the UI, `ui/src/overlay.rs` draws it and the window's life is in
  `ui/src/app.rs`; the quick dock is drawn in it): a transparent window over everything. Under
  gamescope (the UI runs as an X11 client) it is a `STEAM_OVERLAY`, the layer of Steam's quick access menu (not
  `GAMESCOPE_EXTERNAL_OVERLAY`: gamescope shows a single external overlay, the most opaque): marked after its first map, then mapped
  again (gamescope reads the property when a window appears), and kept mapped; gamescope draws
  it over the game and the game keeps the focus. Elsewhere (cage) it is a plain window shown only
  while something is drawn: the game's frame is gone meanwhile (best effort).
- **A game's start** (gamescope only): gamescope shows a new window the moment it appears, a
  second or two before the game draws, so an empty window flashed up. From the loading screen
  on, the shell pins its own main window (`STEAM_GAME` = 769 on it and
  `GAMESCOPECTRL_BASELAYER_APPID` = 769 on the root, `input_link::hold_screen`), keeps the
  loading screen up until the game makes its swapchain (the gamescope layer's
  `[Gamescope WSI] Creating swapchain` line in the game's output, plus 350 ms; 3 s after the
  window at the latest), fades to black in 260 ms and lets go. A game that stops first ends
  the hold at once.
- **A game's end** (gamescope only; Quit game in the panel): the overlay window fades black
  over the running game (260 ms), then the shell pins its main window as above, shows it black
  and only then ends the game, so nothing the ending game still maps or closes is seen; the
  next screen fades in out of the black (260 ms) and the pin is let go. A game that ends by
  itself cuts to the next screen.
  `tests/overlay-test.sh` checks both. Finding: `gamescopectl screenshot` (the shell's `shot`)
  leaves external overlays out, so the label can't be seen in a headless screenshot; the test
  checks that the window is marked, that the game stays on screen and focused, and the overlay's
  look through the window fallback. Whether gamescope's real output shows it is verified on the
  Retroid / a PC with a display, not here.

## The quick dock

The in-game entry point (there is no pause menu): a glass panel at the right edge of the screen over
the running game (`docs/ui-design.md`, "In-game panel"), drawn by `ui/src/overlay.rs` inside the
overlay window (above), which also holds its state and navigation. Its head shows the game's art,
its title, where its saves go and the clock; then the rows with icon, name and current value, a
hairline and Quit game apart; the hints are at the foot. **A short press of Guide** opens it and
closes it again (a hold of about a second is mouse mode and stays that); **Back + Start held for a
second** does the same on pads without Guide. B closes it too (there is no Resume row). While it is
up the pad drives the dock and the game sees idle pads (`dock {open}`, above). Up and Down move
between the rows (Up from the first row is Quit game), A acts, and Display opens as a page inside
the panel (Left and Right change a value, B goes back to the rows).

The dock does **not pause the game**, as SteamOS's quick menu does not: Display and Performance
changes are seen on the running game. Only what needs the shell's full screens pauses it; Back from
those screens resumes the game. After a sleep the game goes on by itself. A pulled memory card
pauses the game under one question (Save to internal memory, unless that is off / Quit game); a card put back
answers it.

| Row | What it does |
| --- | --- |
| Display | A page in the panel: frame rate limit (Off, 30, 40, 60, Display rate, and Half rate where it is not one of those), scaling filter (Linear, Nearest, FSR, NIS), sharpness 0 (sharpest) to 20. Sharpness only counts for FSR and NIS. The row's value reads "60 fps · FSR". |
| Performance | A steps to the next level in place: Off, FPS, Normal, Full (Zircon's own overlay, drawn in the overlay window); the level is shown as three small bars. |
| Controllers | Pauses the game and opens the Controllers screens (pads, layout editor of this game); Back returns to the game. |
| Mouse mode | Turns this pad into the mouse and back, as holding Guide does (greyed out for a passthrough game). |
| Saves | Pauses the game and opens the save manager. |
| Reset game | Starts the game again (the old Reset; plain games only). |
| Quit game | The console's quit (`Quit game` above), with the saving as before. Set apart under a hairline. |

A greyed row can be focused; its reason is shown above the foot.

With a film in an external player the dock has no Saves or Reset game.

**Where the settings live.** Per game, by game id, in `<data>/dock.json` (`ui/src/dock.rs`):
the console's own, never on a memory card and never passed to the game. A game with none gets the
defaults (no limit, Linear, sharpness 2, overlay off). They are applied when a game starts (the
input service announces it) and at every change, so a game started again gets its limit and filter
back and another game does not inherit them.

**How they reach gamescope** (as Steam's quick menu does on SteamOS): X11 properties on the root
window of gamescope's Xwayland, set by the shell, `GAMESCOPE_FPS_LIMIT` (frames a second, 0 = none;
Display rate is the screen's refresh, Half rate half of it), `GAMESCOPE_SCALING_FILTER` (0 linear,
1 nearest, 2 FSR, 3 NIS) and `GAMESCOPE_FSR_SHARPNESS` / `GAMESCOPE_SHARPNESS` (both, the same
value). Finding: gamescope acts on the frame rate limit only when it runs with `-e` (Steam
integration; with it the WSI layer's limiter turns on), so the session starts `gamescope -e`. The
Performance overlay is the UI's own (`ui/src/perf.rs` reads, `ui/src/overlay.rs` draws): frame timing
from gamescope's SysV message queue (key `ftok("mangoapp", 65)`, read without blocking off the UI
thread; it needs no `--mangoapp`), CPU load per thread from /proc/stat, temperatures from hwmon,
GPU load and video memory from the amdgpu files in /sys/class/drm (other drivers: `fdinfo`), memory
from /proc/meminfo, the game's part of both from its processes (`ui/src/usage.rs`); a
reading the machine cannot give is not shown. The shell also sets `GAMESCOPE_BLUR_MODE` 1 (blur under
the panes over a game), the radius and the fade (`ui/src/dock.rs`).

**Without gamescope** (cage), Display and Performance are greyed out with a short reason;
the rest works, and the overlay window is the plain window fallback.

`tests/dock-test.sh` runs vkcube through the launch path in headless gamescope, taps the dock
open with a fake pad (`ZIRCON_INPUT_DOCK_BUTTON=back+rb`: tests never press Guide) and checks the
presented frame rate with the limit off and at 30, the properties and that settings stick per game.
The performance level is checked by the UI's log line when it changes; the overlay's pixels are
not checked there (gamescope hands out no screenshots under `-e`).

## The first-window wait, in short

Plain games send no `ready`. Without the wait the Playing screen would be empty for a minute while
Wine copies and updates a prefix, so the shell stays on Loading until the game's window exists.

## On a handheld

The same interface runs on a handheld that starts straight into the one game it holds.
`ZIRCON_HANDHELD` names a folder the handheld's system shares with it (`ui/src/handheld.rs`):

- `status`: one `name value` per line, replaced as a whole: `battery`, `volume`, `brightness` in
  percent, `charging` 0 or 1.
- `ask`: a pipe Zircon writes lines to: `volume <steps>` and `brightness <steps>` (negative: less),
  `sleep 0`, `off 0`. The system does it and the next `status` says so.

With it set, the quick dock starts with Volume and Brightness (Left and Right change them) and has
no Controllers row, its head and the home screen's pill show the battery instead of the card, the
home screen offers Sleep and Power off, and the game is played where it lies: the medium's `game/`
folder is used as it is, nothing is installed. Saves go to internal memory.

## Folders

| Folder | What |
| --- | --- |
| `$XDG_DATA_HOME/zircon` | staging, the internal card, `installs/`, `players/`, `console.toml`, `display.conf` (and, while a mode is on trial, `display-trial.toml`) |
| `$XDG_CACHE_HOME/zircon` | each game's cache folder (`<id>/`: Wine prefix, shader caches), `ui-art/` (discs' pictures, shrunk) |
| `$XDG_RUNTIME_DIR/zircon` | control sockets, game configs, game folder links, overlays |

## Environment variables

Zircon's own are `ZIRCON_*`: `ZIRCON_HANDHELD` ("On a handheld", above), `ZIRCON_SESSION` (set in a plain game's environment to find its
processes), `ZIRCON_WINE` and `ZIRCON_WINE_PREFIX` (the Wine tree and the template prefix; defaults `/usr/lib/zircon/wine` and `/usr/lib/zircon/wine-prefix`), and the test hooks `ZIRCON_TEST_LOOP_ONLY`, `ZIRCON_TEST_LOOP_AS_DISC`
and `ZIRCON_TEST_DISC_MBPS` (never set outside tests). `NOVADISC_PROTOCOL` is the console protocol's.
