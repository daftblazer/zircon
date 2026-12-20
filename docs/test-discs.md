# Test discs

Zircon's test media and the checklist `tests/conformance-test.sh` runs them through
(`disc-format.md`, `console-protocol.md`). The folder and script keep the old name
"conformance". The kit holds no game files: its games are a shell script, a few lines of
C and a tiny Windows program, all built from source in this repository.

## Building the kit

```
novadisc/conformance/make.sh <outdir>      # or tests/test-kit.sh, which makes it in target/kit
```

```
<outdir>/valid/<name>/     discs a player must handle
<outdir>/invalid/<name>/   discs a player must refuse
<outdir>/cards/<name>/     memory cards
<outdir>/SKIPPED           parts that could not be built here, and why (absent if none)
```

Copy a folder to a stick, or burn it, to test a player on real media; most players can also open
a folder directly. The script needs `python3` and `cargo`. Two parts need more and are skipped
(and listed in `SKIPPED`) when it is missing: `valid/protocol-game` needs a C compiler and SDL3
development files; `valid/windows-game` needs `clang`, `llvm-dlltool` and `lld-link`. **A skipped
part is not a pass**: a player that claims a feature must test it with that part built.

## What `novadisc-maker check` verifies

`novadisc-maker check <folder>` exits 0 for a good medium and 1 for a defective one, and prints
why. It checks the standard's rules for the **media**, so a disc maker can run it before burning.
`cargo test` runs it over the whole kit (valid media must pass, invalid media must fail for the
stated reason). It verifies:

| Medium | What `check` verifies |
| --- | --- |
| Game disc | `novadisc.toml` parses; `novadisc = 1`; `id` follows the grammar of "Ids" in `disc-format.md`; `title` is 1 to 200 characters; `disc` is in range; at least one `[[launch]]`; entries with an unknown `platform` or `protocol` are skipped and at least one entry is left; no entry has a `runtime` or `tested_with` key, and there is no `saves` field (all three were removed from the format); `version`, when present, is 1 to 64 characters; only plain, world-readable files and folders, and nothing at the root or in `art/` beyond the standard's names and `extras/`; every `exec` is a relative path to an existing file inside `game/`; art files that exist are PNGs within the sizes of "Layout of a game disc"; with `[[part]]` entries, that they follow "Parts" and that the parts this disc holds are on it |
| Old or newer manifest | a manifest without `novadisc` is reported as one that must be rebuilt, a newer `novadisc` as "needs a newer player" |
| Memory card | `card.toml` parses, `id` is a UUID, the format is known |

It does not run anything and does not look at a player, so it cannot show that a player does the
right thing with these media. That is the next part.

## What a player's own test must check

Run each test medium in the player and check what is said here. "Refuse" means: the player does
not start anything, shows one clear message (its wording is its own, but it names the reason in
the table), and neither crashes nor hangs.

### Detection

| Test | Medium | The player must |
| --- | --- | --- |
| D1 | any `valid/` disc | recognize it as a NovaDisc and show its `title` |
| D2 | an empty USB stick or a folder with no marker | ignore it: start nothing, show nothing |
| D3 | `cards/blank` | recognize a memory card and show its `name` |
| D5 | a stick holding both `novadisc.toml` and `card.toml` (copy `card.toml` into `valid/shell-linux`) | read it as a game disc (the table's order) |

### Refusing invalid discs

| Test | Medium | The player must refuse because |
| --- | --- | --- |
| R1 | `invalid/old-format` | it is not a format 1 manifest and the disc must be rebuilt |
| R2 | `invalid/newer-format` | it needs a newer player |
| R3 | `invalid/unknown-platform` | its only launch entry names a platform the player does not know: say it needs a newer player |
| R4 | `invalid/runtime-field` | a launch entry has the removed `runtime` key: refuse, naming the field |
| R5 | `invalid/saves-field` | a `saves` field, which no longer exists: refuse, naming the field |
| R6 | `invalid/missing-exec` | the launch target is not on the disc |
| R7 | `invalid/exec-outside-game` | the launch target leaves `game/` |
| R8 | `invalid/no-launch` | the disc does not say how to start |
| R9 | `invalid/bad-id-bare-uuid` | the id is a bare UUID with no `uuid:` prefix |
| R10 | `invalid/bad-id-empty-store-id` | the id `steam:` has nothing after the store key |
| R11 | `invalid/bad-id-uppercase-store` | the store key `Steam` is not lowercase |
| R12 | `invalid/bad-id-long-variant` | the variant is longer than 32 characters |
| R13 | `invalid/symlink` | `game/` holds a symlink (to a host file): a player must not follow it; `novadisc-maker check` fails the disc |
| R14 | `invalid/stray-root-file` | a file at the root that the standard does not define (extra files go in `extras/`); a player ignores it, `check` fails the disc |
| R15 | `invalid/tested-with-field` | a launch entry has the removed `tested_with` key: refuse, naming the field |

### Starting games

| Test | Medium | The player must |
| --- | --- | --- |
| G1 | `valid/shell-linux` | on a player that runs `linux-x86_64`: start `hello.sh` with its working directory the folder containing the program; the game prints `NOVADISC-CONFORMANCE ran` and writes `marker.txt` (in the place the player keeps the game's saves, if it provides one); on any other player: say it cannot run this disc and which platforms the disc offers |
| G2 | `valid/multi-launch` | skip the `linux-aarch64` entry when it cannot run it, take an entry for its own platform before others (the first such in manifest order), and say so when none can |
| G3 | `valid/windows-game` | on a player that runs `windows-x86_64`: start `windows-game.exe` (a console window prints where it started and opens a window) by the player's own means; on a Linux player that is Wine; never as a Linux program |
| G4 | `valid/set-1of2`, `valid/set-2of2` | show both as the same game (same `id`), discs 1 and 2 of 2; a player that asks for "disc 2" accepts `set-2of2` |
| G5 | `valid/with-art` | show `art/title.png` where it uses it, copy `art/icon.png` to the save folder with `icon` set; ignore a disc without art (G1) and use no art for a file that is not at its fixed path |
| G6 | any valid disc | never write to the disc |
| G8 | read-only medium | play a disc from a medium that cannot be written (a mounted ISO) |
| G9 | `valid/unknown-entry` | skip the entry with the unknown platform `macos-arm64` and start the `linux-x86_64` one as in G1; show the disc's `version` if it shows versions |

### The console protocol

For players that speak `protocol = 0` (skip all of this if yours does not; `valid/protocol-game`
then only needs to start as an ordinary program):

| Test | The player must |
| --- | --- |
| P1 | pass `--game-dir`, `--save-dir`, `--cache-dir`, `--config` and `--control` and `NOVADISC_PROTOCOL=0`, and start the game with `valid/protocol-game`'s `test-game` |
| P2 | see `ready` within 10 s of the connection |
| P3 | send `pause` and see `paused` within 100 ms (the game's screen stops counting); `resume` and see `resumed` |
| P4 | send `flush_saves` and see `saved`; the file is in `--save-dir` and complete |
| P5 | send `reset` and see `ready` again; the counter restarts |
| P6 | send `quit` and see `saved`, `exited`, and the process end within 5 s |
| P7 | kill the player's end of the socket: the game flushes and exits (the "player gone" rule) |
| P8 | answer the game's `choose_card` (it asks at boot) with a card, and later saves land on that card |
| P9 | treat a game that never speaks the protocol (`valid/shell-linux`) as an ordinary program, without waiting for `ready` |

### Memory cards

| Test | Medium | The player must |
| --- | --- | --- |
| C1 | `cards/blank` | accept it; write a game's save under `saves/<id>/save/` with the swap order of "Writing saves to a card"; after a clean quit the card holds `save/` and `meta.toml` and no `save.tmp/`, `save.new/` |
| C2 | `cards/with-save` | find the save of `valid/shell-linux` (folder `saves/<its id with : as ->/`) and make it available to that game; offer no save to any other game |
| C3 | `cards/with-save` after creating `saves/<id>/save.tmp/` and a second copy with `save.new/` next to `save/` (the two interrupted states of the repair table) | repair as the table says before reading, never losing the complete copy |
| C4 | `cards/with-save` | keep one save per game per card: a second save of the same game replaces the first (the previous one goes to `history/`) |
| C5 | a card with `format = 5` in `card.toml` | refuse it as needing a newer player |

There is no test disc for a game in parts yet; `tests/install-test.sh` makes a packed two-disc set
of its own and installs it. (D4 was about video discs, which are gone; its number isn't reused.)

A player passes when every row that applies to it passes. Say in the player's own documentation
which rows do not apply (for instance a player without a Windows layer says it cannot run the
Windows test disc).
