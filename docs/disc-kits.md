# Disc kits

A **disc kit** is everything needed to turn a player's own copy of one game into a valid NovaDisc. Kits are tooling, not part of what a player reads: a player never sees a kit, only the disc
it made. This file says what a kit holds and what `novadisc-maker build` does with it.

A kit never holds the game's files. People bring their own copy (a Steam folder, a GOG
download, a disc image); a kit holds the knowledge of what that copy must look like and what to
do with it. No decryption keys, no game files and no publisher art go in a kit.

```
<kit-dir>/
  recipe.toml      required: what the copy is, what goes on the disc, how it starts
  bin/<program>    optional: the kit's prepare program
  art/             optional: label.png, title.png, icon.png, backdrop.png copied to the disc's /art
  ...              anything else the kit's own build step needs
```

## `recipe.toml`

```toml
format = 1
prepare = "bin/prepare"              # optional: the kit's own build step (below)

[[title]]
id = "gog:1000000001"                          # the disc's id (see "Ids" in disc-format.md)
title = "Example Quest"
art = "art"                          # optional: folder in the kit copied to /art
extra = "extra"                      # optional: folder in the kit copied into game/

[title.files]                        # optional: files that must exist on the finished disc,
"game/ExampleQuest.exe" = "blake3:5b2f..."   # with their hashes: checked after the build

[[title.input]]                      # one entry per kind of copy the kit accepts
name = "GOG install folder"
kind = "folder"                      # "file", "folder" or "prepare"
files = { "ExampleQuest.exe" = "blake3:5b2f..." }   # folder: path in the copy -> hash; all must match

[[title.ini]]                        # optional: settings changed in the game's ini files
file = "game/ExampleQuest.ini"
section = "FirstRun"
key = "FirstRun"
value = "1"

[[title.launch]]
platform = "windows-x86_64"
exec = "ExampleQuest.exe"
args = ["-skipintro"]                # optional
registry = "novadisc-registry.reg"   # optional: from extra/, applied by the player
```

- `format` must be `1`.
- `[[title.launch]]` entries are copied unchanged into the disc's `novadisc.toml`, with the same
  rules as in `disc-format.md`. A title needs at least one.
- `[[title.input]]` kinds:
  - `file`: a single file with `hash`, copied to `game/<dest>`.
  - `folder`: a folder whose listed files all match their hashes; the whole folder is copied to
    `game/`.
  - `prepare`: the copy is handed to the prepare program. `hash` is optional.
- `extra`: a folder of files the kit author wrote (a registry file, a small config file), copied
  into `game/` after the copy, keeping its subfolders. Never the game's own files: a kit holds
  knowledge only. A file already in `game/` is not replaced: the build fails instead.
- `[[title.ini]]`: one setting each, applied after `extra` and before `[title.files]` is checked.
  `file` is a path on the disc starting `game/` (letter case ignored, as Windows does); the
  setting `key=value` is replaced in `[section]` (both matched ignoring case), or added at the end
  of the section, or the section is added at the end of the file. The file's line endings are
  kept. A missing file fails the build.
- `[title.files]`: path on the disc (starting `game/`) to `sha1:<hex>` or `blake3:<hex>`. After the
  build, `novadisc-maker` checks every listed file and fails on a mismatch ("the built disc does
  not match the recipe"). These hashes are how a kit knows the copy was the right one: the finished
  disc itself carries no hashes.
- `novadisc-maker hashes <copy>` prints the hash of every file of a copy as `path = "blake3:..."`
  lines, to paste into a recipe.
- `novadisc-maker registry <copy>` prints the registry file a GOG copy's installer would have
  written (from its `goggame-<id>.script`), with `{game}` for the game folder, for a kit's
  `extra/novadisc-registry.reg`.

## `novadisc-maker build`

```
novadisc-maker build --from <copy> [--from <copy>...] <kit-dir> <out-disc-dir>
```

1. Reads `recipe.toml` and checks it.
2. Checks the copy against the inputs: `file` and `folder` inputs by hash, `prepare` inputs by
   asking the prepare program to `identify` it. A copy no input accepts is refused with the list of
   what the kit accepts.
3. Builds `game/`: copies the file or folder, or runs the prepare program.
4. Copies the kit's art (and, without a kit icon, the icon from a Windows launch `.exe`), checks `[title.files]`, and writes `novadisc.toml` (`novadisc = 1`, the
   title's `id` and `title`, `disc` from the input, the launch entries).
5. Validates the result the way `novadisc-maker check` does.

A kit can't make a game in parts (packed, or over several discs) yet.

`<out-disc-dir>` must be missing or empty (a freshly formatted drive's own folders are left
alone), and not inside the copy. On failure the maker removes what it wrote.

## Prepare programs

A prepare program is a kit's own build step: a program in the kit (`prepare` in the recipe) that
recognizes the player's copy and writes the game's files. It carries all knowledge of the
original system: containers, compression, byte orders, patches, DLC, and any decryption, which is
the kit author's business and never the standard's. The maker runs it **directly on the host**,
with the kit directory as its working directory and `NOVADISC_PREPARE=0` in the environment (no
container: a kit that needs tools lists them in its own docs).

```
<prepare> identify --input <path> [--input <path>...]
<prepare> build --input <path> [--input <path>...] --title <id> --input-name <name> --out <dir>
```

- **`identify`** decides whether the inputs are a copy it accepts. On success it prints
  `{"event":"identified","title":"<id>","input":"<name>"}`, naming a `[[title]]` and one of its
  `kind = "prepare"` inputs, and exits 0. Otherwise it prints `{"event":"error","message":"..."}`
  (for example "This is the European disc; this kit supports the US one") and exits non-zero.
- **`build`** writes the game's files into `--out` (the disc's `game/`, empty), and nowhere else.
  It may print `{"event":"progress","message":"Unpacking files","done":120,"total":4096}` (`done`
  and `total` optional) as often as it likes, and `{"event":"error","message":"..."}` on failure.
  Exit 0 means done.
- Output is one JSON object per line on stdout; other stdout and stderr lines are logged.
- **Rules:** no network, no questions to the player, nothing written outside `--out`. The same
  inputs must always give the same files. Modified copies are refused, not patched around.
