# Game discs and memory cards

How Zircon reads game discs and memory cards. The format exists for one owner's discs and one
player (Zircon), so it changes when they need it to: when it changes, the discs are rebuilt.
`novadisc = 1` stays until a change would make old discs misread; then the number goes up and
Zircon refuses discs with a number it does not know.

## Media

A medium is a USB drive, SD card or optical disc. Zircon looks at its root only:

| Medium | Marker at its root | Described in |
| --- | --- | --- |
| Game disc | `novadisc.toml` | this file |
| Memory card | `card.toml` | this file |

The first marker in table order wins. A medium with none is ignored, so an ordinary flash drive
never starts anything. Manifests are untrusted input (over 1 MiB is invalid), nothing on a medium
is run or followed (no symlinks), and media are mounted without device files or setuid. Zircon
never writes to a disc; the only media it writes are memory cards.

## Layout of a game disc

```
/novadisc.toml        the manifest
/game/                the game, exactly as it runs: plain files and folders
/art/title.png        optional: the game's logo
/art/icon.png         optional: the game's icon, square (copied to the card with its saves)
/art/label.png        optional: the picture printed on the disc
/art/backdrop.png     optional: a wide picture shown behind the game's title
/extras/              optional: anything else (manuals, SHA256SUMS); Zircon ignores it
```

A game that is packed, spans several discs or has builds for several platforms is laid out in
parts instead of one `game/` folder ("Parts" below).

- Only regular files and folders, all readable by everyone. No symlinks, devices, pipes or sockets.
- The executable bit may be missing (exFAT has none): Zircon makes launch targets executable.
- `game/` is the game as it runs on any PC: copy it to a folder and it starts like a DRM-free game.
  Everything a game needs that a store or installer would give it is in `game/` (see "No store").

| Art file | Format | Size |
| --- | --- | --- |
| `art/title.png` | PNG, transparency allowed | at most 2048 x 2048 px |
| `art/label.png` | PNG, square, for printing | 2835 x 2835 px (120 mm at 600 dpi) |
| `art/icon.png` | PNG, square, transparency allowed | 256 x 256 to 1024 x 1024 px |
| `art/backdrop.png` | PNG, 16:9 | 1920 x 1080 to 3840 x 2160 px |

`art/` holds only what Zircon shows. `art/label.png` is also the file the disc's label is printed
from. Other packaging (a case insert, a manual) goes in `extras/`, for example `extras/Print/`, in
whatever format prints best: Zircon doesn't read it.

Art is optional; a missing or broken art file means no art (`novadisc-maker check` flags it).

## The manifest: `novadisc.toml`

```toml
novadisc = 1
id = "steam:1121560"
title = "Atelier Ryza 2: Lost Legends & the Secret Fairy"
version = "1.0 + Sync Fix"                         # optional

[[launch]]
platform = "windows-x86_64"
exec = "Atelier_Ryza_2_DX.exe"
```

| Field | Required | Rules |
| --- | --- | --- |
| `novadisc` | yes | `1`. |
| `id` | yes | `<store>:<the store's id>` ("Ids" below). Names the game's saves on memory cards, so it never changes between reburns. |
| `title` | yes | 1 to 200 characters. |
| `version` | no | Free text, 1 to 64 characters. Changes whenever `game/` changes. Compared only for equal or not. |
| `disc` | no | `[n, total]`: this disc of a set (same `id` on each). Default `[1, 1]`. |
| `launch` | yes | One or more `[[launch]]` entries. |
| `part` | no | `[[part]]` entries ("Parts" below). None: the game is the plain `game/` folder. |

Unknown keys are ignored. Paths are relative, use `/`, and never contain `..` or start with `/`.
A manifest Zircon can't use gets one clear message on screen, never a crash or a hang.

### Launch entries

| Field | Required | Rules |
| --- | --- | --- |
| `platform` | yes | `linux-x86_64` or `windows-x86_64` (32-bit programs included). `linux-aarch64` and `linux-riscv64` are reserved: valid, but Zircon never runs them (builds for players on other hardware, so one disc can carry them all next to the same game data). |
| `exec` | yes | The program, relative to `game/`; must exist inside `game/`. |
| `args` | no | List of arguments (at most 64, each at most 4096 bytes). Protocol games get the protocol's arguments after these. |
| `registry` | `windows-*` only | A `.reg` file in `game/` to import before starting (below). |
| `protocol` | no | `0`: the game speaks the console protocol (`console-protocol.md`). |

- **Linux programs** run on Zircon's own libraries (no Steam Runtime). A game that needs
  libraries Zircon doesn't have carries them in `game/`, with a start script as `exec` that sets
  `LD_LIBRARY_PATH`. Emulated games are Linux programs: the emulator is the `exec`.
- **Windows programs** run in Zircon's own Wine build. The Windows user is `player`; its folder
  is `C:\users\player`.
- **Choosing**: a Linux entry wins over a Windows one; among the same platform, the first in the
  file. If none can run, the screen says what the disc offers.
- The working directory is the folder holding `exec` (as Windows games expect).

**Registry files.** For Windows games that read values their installer wrote. UTF-8 `regedit`
export (`Windows Registry Editor Version 5.00`), at most 1 MiB, keys only under
`HKEY_LOCAL_MACHINE\Software` and `HKEY_CURRENT_USER\Software`. `{game}` in value data stands for
the Windows path of `game/` (no trailing backslash); Zircon substitutes it (each `\` as `\\`) and
imports the file before starting, skipping the import when the same text was already applied. A
disc that needs its own copy of a DLL to win over Wine's sets
`HKEY_CURRENT_USER\Software\Wine\DllOverrides` here.

**No store.** Nothing from a store runs on Zircon: no client, no bridge, no runtime. A game must
run from `game/` alone, offline, as a DRM-free copy does; whatever it needs for that is part of
the disc, put there when the disc is built (its disc kit says how). A disc never needs anything
outside `game/`.

### Parts

Most discs need none of this: a game that fits its disc is a plain `game/` folder. Parts are for a
game that is packed to fit, too big for one disc, or built for several platforms. Installing lays
the parts it needs over each other in one folder, and that folder is the game: every path in
`[[launch]]`, and every `game/` elsewhere in this file, means the installed folder.

```toml
novadisc = 1
id = "gog:1234567890"
title = "A Very Big Game"
version = "1.2"
disc = [1, 2]                           # the other disc says [2, 2]; the rest is the same

[[launch]]
platform = "linux-x86_64"
exec = "bin/game"

[[launch]]
platform = "windows-x86_64"
exec = "game.exe"

[[part]]                                # the data, once, for every platform
path = "parts/data.squashfs"            # packed
size = 52100000000
disc = 1

[[part]]
path = "parts/more-data.squashfs"
size = 31000000000
disc = 2

[[part]]
path = "parts/linux"                    # a plain folder
size = 210000000
disc = 2
platforms = ["linux-x86_64"]

[[part]]
path = "parts/windows"
size = 260000000
disc = 2
platforms = ["windows-x86_64"]
```

| Field | Required | Rules |
| --- | --- | --- |
| `path` | yes | On its disc: `game` or `parts/<name>` for a folder, `game.squashfs` or `parts/<name>.squashfs` for a packed one. Each path once, at most 64 parts. |
| `size` | yes | The bytes of its files once installed (sum of the file sizes). Zircon needs it for the room check and the progress bar before it has seen every disc. |
| `disc` | in a set | The disc of the set that holds it. |
| `platforms` | no | The platforms that need it (the names of `platform`). Left out: every platform. |

- **Only what is needed is installed**: the parts without `platforms` and those naming the platform
  of the chosen launch entry. Two parts that can be installed together never hold the same file.
- **Packed parts** are SquashFS 4 files, zstd, blocks of at most 1 MiB, holding only regular files
  and folders; the image's root is the installed folder. They are unpacked when the game is
  installed, so a packed game runs exactly like a plain one. To make one:
  `mksquashfs <folder> game.squashfs -comp zstd -Xcompression-level 19 -b 1M -all-root -no-xattrs`.
- **Sets**: every disc has the same manifest except for `disc`, so any disc can go in first and
  Zircon knows which others it still needs. The install is complete when every needed part is in;
  a disc with none of them is never asked for. Discs whose manifests differ are not one set (a new
  build of a set changes `version`). Afterwards any disc of the set starts the game.
- A set without parts is the older kind: every disc holds a complete `game/` of its own.
- One file can't be split over discs, so the largest file must fit on one disc once packed.
- **Saves** are one per `id`, whatever the platform. A game whose builds can't read each other's
  saves needs a `+variant` id and its own disc.
- A part that names only platforms a player doesn't know is ignored, like such a launch entry.

### What goes to the card

Everything a game writes is kept per card, never on the disc or in a shared install: writes inside
`game/` and in its home folder (Windows: `C:\users\player`, plus the user registry). All of it goes
to the card; a disc cannot choose a part. What a console can make again (shader caches, temporary
files) is not part of it and stays with the installed game.

## Ids

`id` comes from the store the game was bought in, so a title keeps one id across reburns and
saves never mix between different games. Different stores are different games
(`steam:413150` and `gog:1453375253` don't share saves).

```
id        = store ":" store-id [ "+" variant ]  |  "uuid:" uuid
store     = 1 to 16 of [a-z0-9]         (steam, gog, itch, epic, ...)
store-id  = 1 or more of [A-Za-z0-9._-]
variant   = 1 to 32 of [a-z0-9-]        (a modded build whose saves must not mix: steam:22300+ttw)
uuid      = lowercase 8-4-4-4-12 hex    (games from no store; no variant)
```

ASCII, compared exactly, at most 64 characters; anything else makes the manifest invalid.

| Store | The id | Where to find it |
| --- | --- | --- |
| `steam` | app id | `store.steampowered.com/app/<id>` |
| `gog` | numeric product id | `goggame-<id>.info` in the install folder |
| `itch` | numeric game id | the game's itch.io dashboard or API page |
| `epic` | catalog item id | `CatalogItemId` in the Epic launcher manifest |

## Memory cards

A memory card is a USB drive or SD card formatted **btrfs** with `card.toml` at its root (a
`card.toml` on another filesystem is not a card; Zircon offers to format it).

```
/card.toml
/saves/<id>/save/                the game's save (a btrfs subvolume)
/saves/<id>/history/<time>/      earlier versions of save/ (read-only snapshots)
/saves/<id>/meta.toml            title, last played, icon
```

`<id>` is the game's id with `:` turned into `-` (`steam-413150`, `steam-22300+ttw`); read back by
turning the first `-` into `:`.

```toml
# card.toml
format = 1
id = "0d4f2c1a-0000-4000-8000-000000000001"   # UUID of this card
name = "Memory Card 1"                        # empty: shown as "Memory Card"
created = 2026-11-02T18:00:00Z                # optional

# saves/<id>/meta.toml
title = "Stardew Valley"
last_played = 2026-11-02T18:30:00Z
icon = "icon.png"                             # optional, copied from the disc's art/icon.png
```

- One save per game per card (a second save is a second card); earlier versions in `history/`.
- What is in `save/` is the game's business: Zircon copies it whole, never reads into it.
- No play time is counted or shown.
- A card with an unknown `format` is refused.
- Every file and folder on a card is created readable and writable by everyone (`0666`/`0777`):
  cards move between machines with different user ids.

### Writing saves to a card

Pulling a card at any moment leaves the previous save or the new one, never a mix. `save/`,
`save.tmp/` and `save.new/` are btrfs subvolumes:

1. Make `save.tmp/` a writable snapshot of `save/` (an empty subvolume when there is none), make
   its contents equal to the new save (unchanged files stay shared), `fsync` files and folders.
2. Rename `save.tmp/` to `save.new/` (the new copy is complete).
3. Rename `save/` to `history/<time>/` (its `last_played` in UTC, `YYYYMMDDTHHMMSSZ`), make it
   read-only; rename `save.new/` to `save/`.
4. Write `meta.toml` (temp file, then rename), `syncfs` the card, and only then say "saved".

Whoever reads `saves/<id>/` first repairs an interrupted write:

| Found | Repair |
| --- | --- |
| `save.tmp/` | delete it |
| `save.new/` and `save/` | finish step 3 |
| `save.new/`, no `save/` | rename `save.new/` to `save/` |
| a writable subvolume in `history/` | make it read-only |

**History.** Restoring an old version writes it as a new save (the steps above), so the version it
replaces lands in `history/` too. Old entries may be deleted for space; the newest is always kept.

## Filesystems

Zircon reads exFAT, ext4, btrfs and UDF 2.01/2.50, and writes only btrfs (memory cards). Game
sticks and SD cards are exFAT (any PC can prepare them); optical discs are UDF 2.01 on BD-R or
M-DISC. There is no file list or hash on a disc: Blu-ray's error correction reports damage as read
errors, and the disc kit checks the copy when the disc is built (`extras/SHA256SUMS` for a manual
check).

## Proposal: settings that stay on the machine

**Not part of the format yet.** Nothing reads or checks this; the sections above are the format.

A memory card moves between machines, and some settings should not: the resolution, frame rate and
upscaling chosen on a living-room PC are wrong on a handheld. Today they travel with the save,
because everything a game writes does. The disc could name the exceptions:

```toml
device = ["home/.config/some-game/graphics.ini"]
```

| Field | Required | Rules |
| --- | --- | --- |
| `device` | no | Files that belong to the machine, at most 64. Each starts with `home/` (the game's home folder; for Windows programs `C:\users\player`) or `game/`, then a relative path to one file: no folders, no wildcards. |

- **Everything not listed goes to the card**, as now. A list that misses a file costs a wrong
  graphics setting, never progress. A list of what to save would fail the other way round, so it
  stays out: the format has no `saves` field.
- **Each machine keeps one copy per game**, whichever card is in: the screen and the graphics chip
  are the same whoever plays, and a new card starts with the settings the machine already has. It
  lies next to the installed game's other local files, is put in place before the game starts and
  taken back when the game ends, and is never written to a card or to `history/`.
- **First start on a machine**: there is no copy, so the game starts with its defaults. If the card
  still holds the file from before the disc listed it, that one is used once.
- **Restoring an old save** leaves the machine's settings alone.
- **Losing them is harmless**: they are deleted with the installed game, and the game makes new ones.
- **For the person building the disc**: list a file only when it holds nothing but display and
  performance settings. A file that also holds progress, or choices that belong to the player
  (language, controls, volume), is not listed. Settings inside a save file can't be split out, and
  neither can the Windows registry, which stays with the save.
- Unknown keys are ignored, so a player that doesn't know `device` treats such a disc as today and
  `novadisc = 1` stays.

What it would touch: the manifest reader and `novadisc-maker check` (path rules, and a test disc
with a bad path), the save copy at the start and end of a game, and "What goes to the card" above.
