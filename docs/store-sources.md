# Copies from stores (design note)

Status: GOG is built (`novadisc-maker fetch gog:<id>`, `fetch --list`, and `new-game --from` reading
a GOG copy); the rest is planned. Nothing here changes the disc format, the kit
format or what a player does: a disc made this way is the same disc, and the kit is the same kit.
Only the step before `novadisc-maker build` (getting the player's own copy into a folder) gets
easier.

## The problem

`novadisc-maker build --from <copy>` needs the player's own copy as a folder. Today the player makes
that folder by hand: a Steam install folder (Stardew Valley), or a GOG offline installer unpacked
with innoextract (Fallout 3). Writing a kit also means finding out by hand which program starts the
game, on which platform, and what the store's installer would have set up around it.

## What stores already do

Store launchers keep each game as a plain folder plus a little metadata, and open-source tools
can download that folder with the owner's own account:

| Store | Download tool | Metadata it has |
| --- | --- | --- |
| GOG | `gogdl` (used by Heroic) | product id, title, platforms, the launch task (exe, arguments, working dir), `goggame-<id>.info` and `.script` (registry values, save paths) |
| Steam | `steamcmd`, DepotDownloader | app id, title, launch options per platform, `installscript.vdf` (registry values, redistributables) |
| Epic | `legendary` (used by Heroic) | app name, title, launch exe and arguments |
| Amazon | `nile` (used by Heroic) | product id, title, launch exe |

Heroic Games Launcher is a front end over `legendary`, `gogdl` and `nile`. A game it installed is
a folder plus entries in its metadata files.

## How well each store fits an offline disc

- **GOG:** a good fit. Games are DRM-free and meant to run from their files alone. Some need the
  registry values their installer sets; the `.script` file in the copy lists them, so a player of
  Windows games can apply them.
- **Steam:** mixed. Many games run from their files alone; games that need the client or
  check online can't be made into a disc, and their kits say so.
- **Epic, Amazon:** many games check the owner's account online when they start, which an offline
  disc can't do. Only DRM-free games fit; kits for these stores are case by case.

## Plan

1. **From an installed library.** `novadisc-maker new-game --from-heroic` and `--from-steam` list
   the games already installed by Heroic or Steam on this machine (read from their metadata files)
   and write a starting kit for the chosen one: id (`gog:<id>`, `steam:<id>`, ...), title, the
   launch entry from the store's launch info, and an input describing the copy with its file
   hashes (`novadisc-maker hashes`). Nothing is downloaded. Small: metadata parsing plus the
   existing `new-game`.
2. **Direct download.** `novadisc-maker fetch gog:<id> <dir>` (built; `steam:<id>` planned) runs `gogdl` or
   DepotDownloader to download the owner's copy into `<dir>`, then step 1 makes the kit. The tools
   are separate programs the owner installs: the maker calls them and never ships them, so their
   licences and the owner's login stay outside this project. The login is the tool's own (it
   stores its own token); the maker never sees a password.

## Rules this keeps

- The project never hosts or ships a game, a key or a login: the copy comes from the owner's own
  account, on the owner's machine.
- No decryption and no DRM removal. A game that needs either can't be made into a disc.
- Kits still hold only knowledge (ids, launch entries, hashes, art the kit author made), never
  game files.

## Found out

- `gogdl` downloads the same files as GOG's offline installer (Fallout 3 GOTY, 2026-12-02: all 155
  game files byte-identical; the installer adds only its own `__support/`, an `.ico` and
  `webcache.zip`). A kit's GOG input matches both, so kits need no second input for it.
- GOG's start task (`playTasks` in `goggame-<id>.info`) is often a launcher (`category: launcher`)
  or passes arguments; its paths ignore letter case. The maker skips launchers, fixes the case and
  warns about arguments.
- GOG's Linux copies have the `.info` in `game/` or only a plain `gameinfo` file, and no word on
  the libraries they need (SteamWorld Heist is a 32-bit program).
- GOG's install scripts set registry values (`setRegistry`, which the maker turns into the disc's
  registry file) but some also run a helper installer (`Execute`): The Witcher's writes the game's
  folder and language that way, and the game quits without them. The maker can't see inside it,
  so it warns, and the values go in a kit's registry file.

## To find out before building

- Where Heroic and Steam keep their installed-game metadata on Linux (and Flatpak installs), and
  its format.
- Which libraries GOG's Linux builds need: GOG doesn't say; a disc carries what the game needs in `game/`.
- What Steam's launch options look like for games with several launch entries, and how to pick the
  one a disc should start.
