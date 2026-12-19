# Console protocol

Protocol version **0**. This is the optional protocol a game speaks with its player (Zircon). Windows games don't
use it; it is for native ports that want Zircon's pausing and memory-card picker. It is
used only when the game's launch entry says `protocol = 0` (see `disc-format.md`). A game that
does not speak it is an ordinary program: Zircon starts it and asks nothing more.

A game that speaks it gets what a console gives a game: pausing (for sleep and the console's own screens), save handling and a memory
card choice, all drawn and done by the player. The game stays in charge of its own menus, settings
and saves. The player (the "frontend" below) launches the game, which plays fullscreen and is
controlled over a Unix socket.

Words: **must**, **should**, **may** as in `disc-format.md`. Changes to this file land
before they land in code.

## Starting the game

The player starts the launch entry's program with its working directory set to the program's
folder inside `game/` and these arguments:

```
<exec> --game-dir <dir> --save-dir <dir> --cache-dir <dir> --config <file> --control <socket>
```

- `--game-dir`: the game's folder (`game/` on the disc, or wherever the player keeps it).
  Read-only; the game must not write there.
- `--save-dir`: the game's save folder. The player syncs it to the memory card after each `saved`
  event. The game writes saves nowhere else.
- `--cache-dir`: a folder for things the game can rebuild (shader and pipeline caches, decoded
  assets). It belongs to this player and this game: it is never synced to a memory card and may be
  emptied any time the game is not running. Never put saves or settings there.
- `--config`: a TOML file written by the player (see Config). The game reads it at start.
- `--control`: the path of the control socket. The player is already listening on it.

The environment carries `NOVADISC_PROTOCOL=0`. The player must make every path reachable by the
program: a Windows program run through a compatibility layer sees them as that layer maps them,
and the player passes them in that form. A game must ignore arguments it does not know and must
accept these in any order and also as `--name=value`.

A game started without `--control` runs **standalone**: no socket, and `--game-dir`, `--save-dir`
and `--cache-dir` default to the current directory. That is for development only; a player always
passes every argument.

### Restarting in place (reset)

A game may replace itself with a fresh copy of its program, for example to reset a recompiled game
that cannot be put back to its first instruction in-process. With the SDK: `nd_reexec(argv)`. It
`exec`s the same process (same pid and process group), keeps the control connection open across
the `exec` (the socket fd and any commands not yet handled are handed to the new program through
the environment, with the slot save dirs of the session), and the new program calls `nd_init` as
usual, then sends `ready`. The player sees no disconnect. Commands that arrive meanwhile wait in
the socket and are handled once the new program polls.

## Control socket

The player creates a `SOCK_STREAM` Unix socket, listens on it, and launches the game. The game
connects within **10 s** of starting, or the player may kill it and report it as broken. There is
exactly one connection per launch (kept across `nd_reexec`). After connecting, the game sends
`ready` within **10 s**; that clock stops while a card picker the game asked for is open (see
Memory cards).

Messages are JSON objects, one per line: UTF-8, terminated by `\n`, at most 64 KiB per line.
Both sides must ignore unknown fields and messages whose `cmd`/`event` they do not know.

### Player to game (`cmd`)

| Command | Fields | The game must |
| --- | --- | --- |
| `pause` | | Stop the game (simulation, audio and timers) and reply `paused` within **100 ms**. Keep polling the socket. Presenting frames while paused is optional: the player covers the screen. |
| `resume` | | Continue the game and reply `resumed`. |
| `reset` | | Restart the title as if freshly launched (unsaved progress is lost), then send `ready` again. The paused state is cleared by a reset. |
| `flush_saves` | | Finish every pending save write, then reply `saved`, even when there was nothing to write. |
| `quit` | | Flush saves (sending `saved`), send `exited`, close the socket and exit with status 0 within **5 s**. |
| `card_chosen` | `card` (string, optional), `slot` (number, default 1), `save_dir` (string, slot 2 and up) | Reply to `choose_card`: the name of the card picked, or no `card` if the player cancelled. For `load`, the slot's save dir now holds that card's save (or is empty); read it again. For slot 2 and up, `save_dir` is that slot's save dir (absent when no card was chosen). |

`pause` while already paused and `resume` while running still get their reply.

### Game to player (`event`)

| Event | Fields | When |
| --- | --- | --- |
| `ready` | `protocol` (number), `sdk` (string, optional) | First message after connecting, once the title is running and showing frames, within **10 s** of connecting (show a loading screen first if start-up takes longer). Again after each `reset`. |
| `paused` | | Reply to `pause`. |
| `resumed` | | Reply to `resume`. |
| `saved` | `files` (array of save-dir-relative paths, optional) | Reply to `flush_saves`, and unsolicited after the game itself finishes writing a save. All listed files are complete on disk. |
| `error` | `message` (string), `fatal` (bool, default false) | Something went wrong. Fatal: the game exits right after; the player shows the message. Non-fatal: logged. |
| `exited` | | Last message before a clean exit. |
| `choose_card` | `purpose` (`"load"` or `"save"`), `slot` (number, default 1) | The game is at the point where the original asked which memory card to use. The player shows its card picker and answers with `card_chosen`. Keep running (and polling) meanwhile. `slot`: see Card slots. |

Example session:

```
-> {"event":"ready","protocol":0,"sdk":"0.1.0"}
<- {"cmd":"pause"}
-> {"event":"paused"}
<- {"cmd":"flush_saves"}
-> {"event":"saved","files":["slot-1/counter.txt"]}
<- {"cmd":"quit"}
-> {"event":"saved"}
-> {"event":"exited"}
```

### Memory cards

A game never sees cards, only its save dir. When the game would have asked "which memory card?",
it sends `choose_card`; the player draws one picker (the same in every game) listing the inserted
cards and internal memory, and answers `card_chosen`:

- `load`: the player fills the save dir with that card's save (empty if it has none), and the game
  reads it again.
- `save`: the next saves go to that card.
- Either way, the chosen card is where this session's saves go from then on.
- With one card inserted, or none (internal memory), the player may answer at once without
  showing anything.
- A game that never asks gets the player's default.
- A game may ask before `ready`, as console games read their card at boot: the 10 s `ready` clock
  waits for the answer.

### Card slots

Most games use one card and never mention a slot (slot 1 is the default everywhere). A game that
uses several cards at once (player 2's card in slot B, or up to four on a multitap) asks per slot:
`choose_card` with `"slot": 2`. Slots are numbered from 1; slot 1 is the `--save-dir`.

- Each slot is a card. A card holds one save per game, so a card (or internal memory) serves one
  slot at a time: a slot's picker never offers a place another slot is using.
- For slot 2 and up the player shows the picker whenever there is something to offer; cancelling
  means "no card in this slot". With nothing to offer it answers at once with no card.
- When a card is chosen for slot 2 and up, `card_chosen` carries that slot's `save_dir`: a folder
  the game reads and writes exactly like `--save-dir`. The game never makes up save paths of its
  own.
- A slot keeps its card for the session (until the game asks for that slot again). `saved` syncs
  every slot that has a card. Pulling any slot's card pauses the game, as for slot 1.

```
-> {"event":"choose_card","purpose":"load","slot":2}
<- {"cmd":"card_chosen","card":"Card B","slot":2,"save_dir":"/path/to/slot2"}
```

### Failure rules

- **Player gone.** If the socket reaches EOF or errors, the game behaves as if it got `quit`:
  flush saves and exit. A game never outlives its player.
- **Game gone.** If the game's process exits without `exited`, or the socket closes first, the
  player treats it as a crash: it shows an error and keeps whatever saves are complete.
- **SIGTERM / SIGHUP.** Treated like `quit`: flush saves and exit. The SDK does this for games
  that do not handle those signals themselves.
- **Quit timeout.** If the game has not exited 5 s after `quit`, the player may send `SIGTERM`,
  and `SIGKILL` 2 s later.
- **Pause timeout.** No `paused` within 1 s is a contract violation; the player may still show its
  menu.

## Config

A TOML file written by the player before each launch. The game reads it once at start. Unknown
keys are ignored. Every key is optional; the defaults below apply when missing.

```toml
[display]
fullscreen = true      # false only in desktop testing
width = 0              # 0 = native size of the output
height = 0
vsync = true

[audio]
volume = 100           # 0-100, applied on top of the system volume

[locale]
language = ""          # the player's language: ISO 639-2 (eng, jpn, ...), "" when it has none

[input]
# SDL gamepad mapping strings the game must add (SDL_AddGamepadMapping) before opening pads.
mappings = []
# Player order: SDL joystick GUIDs (or "any") per port. Empty = SDL's order.
ports = []
```

A game's settings are the game's: it draws them in its own menus and keeps them with its saves.

`locale.language` is the language the viewer set on the player. A game that has several may start
in it when the viewer hasn't picked one in the game yet; it may also ignore it. With the SDK:
`nd_config_str("locale.language")`.

## Saves

- Write saves only inside `--save-dir`, in whatever layout the game likes.
- Write atomically: write `name.tmp` in the same folder, `fsync` it, rename over `name`. The SDK's
  `nd_save_file` does this.
- After a save is fully written, send `saved` (the SDK's `nd_saved`).
- Never write anywhere else, including the game dir and the user's home.

## Input

The game reads controllers through SDL, applying the mappings from the config. A player may own a
button combination (for example Back + Start held for 1 s) that opens its menu by sending `pause`.
A game may see that combo as ordinary input; the game is paused right after.

A game never draws the player's own UI (its settings, save locations or memory card pickers).
A game's own menus (title screen, pause and settings menus) are the game's.

## Game SDK

`libnovadisc_core_sdk` (Rust with a C ABI, header `sdk/include/novadisc_core.h`) implements the
game side of this protocol. Link the static library and add three calls:

```c
#include "novadisc_core.h"

int main(int argc, char **argv) {
    if (nd_init(argc, argv) != 0) { fprintf(stderr, "%s\n", nd_last_error()); return 1; }
    /* load the title from nd_game_dir(), saves from nd_save_dir() */
    nd_ready();
    for (;;) {
        for (NdCmd c; (c = nd_poll()) != ND_CMD_NONE;) {
            switch (c) {
            case ND_CMD_PAUSE:       paused = true;  nd_paused();  break;
            case ND_CMD_RESUME:      paused = false; nd_resumed(); break;
            case ND_CMD_RESET:       restart_game(); nd_ready();   break;
            case ND_CMD_FLUSH_SAVES: flush();        nd_saved();   break;
            case ND_CMD_QUIT:        flush(); nd_saved(); nd_exited(); return 0;
            }
        }
        frame();
    }
}
```

`nd_poll` never blocks; call it at least once per frame, including while paused.
`nd_save_file(path, data, len)` writes a save file atomically inside the save dir.
`nd_choose_card(ND_CARD_LOAD or ND_CARD_SAVE)` asks for the card picker; `nd_poll` later returns
`ND_CMD_CARD_CHOSEN` and `nd_chosen_card()` gives the card's name (NULL if cancelled).
Games with several cards use `nd_choose_card_slot(slot, purpose)`; after `ND_CMD_CARD_CHOSEN`,
`nd_chosen_slot()` says which slot was answered, `nd_slot_save_dir(slot)` gives its save dir (NULL
while it has no card) and `nd_slot_save_file(slot, path, data, len)` writes there atomically.
Config values are read with `nd_config_bool/int/str("display.fullscreen", ...)`.
`nd_cache_dir()` is the cache dir. `nd_reexec(argv)` restarts the game in place for a reset (see
Restarting in place); pass it `main`'s `argv`.
