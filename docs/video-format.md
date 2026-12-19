# Video discs

The video disc format Zircon plays (`NDISC/disc.json`, Blu-ray-style menus, Matroska video).

Format version **`0.1-dev`** (experimental, no compatibility promises). Authoring apps such as Spindle
export it.

- **Exact format:** `video/schema/disc.schema.json`, generated from the `ndu-core` structs
  (`video/ndu-core/src/manifest.rs`); a test fails if it's stale.
- **Examples:** `video/test-discs/synthetic/NDISC/disc.json` (top menu, episodes, Setup, pop-up,
  a trimmed Play All; Zircon's `tests/make-video-test-disc.sh` makes its media) and
  `video/test-discs/series-13/NDISC/disc.json` (a 13-episode season, manifest only).

## Layout

A UDF disc (or any drive) with one `/NDISC` folder, which doesn't collide with `BDMV`/`VIDEO_TS`:

```
/NDISC/disc.json    manifest
/NDISC/STREAM/      Matroska titles
/NDISC/MENU/        menu backgrounds, looping clips
/NDISC/ART/         images (backgrounds, button art)
/NDISC/FONT/        fonts
```

Paths in `disc.json` are relative to `/NDISC`.

## What's in `disc.json`

| Field | What it is |
| --- | --- |
| `ndu` | Format version (`"0.1-dev"`). |
| `id`, `title` | The disc's UUID and name. A player keys resume and watched state by `id`, so it must survive reburns. |
| `profile` | Optional: `"NDV 1.0"` says the disc uses only that profile's codecs (below), so any player of that profile plays it. A player refuses a profile it doesn't support, up front. |
| `requires` | Codecs and features beyond the baseline: `codec:hevc`, `feature:...`. A player refuses a disc with an entry it doesn't know, up front. |
| `titles` | Map of title id → `{name, number?, playlist: [{file, in?, out?}], on_end?, events?, popup?}`. Playlist items play gaplessly as one timeline (Play All, cuts). `popup` is the title's own pop-up scene (else the disc's). |
| `groups` | Sagas, seasons: used by the automatic menu. |
| `main` | Required: the title "skip to main content" plays. A disc never traps the viewer in menus. |
| `first_play` | Actions run on insert; empty shows the top menu. |
| `tracks`, `vars` | Logical audio/subtitle tracks matched to MKV tracks by language tag, and optionally by track `title` (a case-insensitive part of the MKV track name, e.g. `"Signs"`) and `forced` (the MKV forced flag), so a signs & songs track and a full one in the same language are different choices; string variables (`audio`, `subs` built in, `subs: "off"`). |
| `scenes`, `top_menu`, `popup` | Menus: a scene has a `background` (image or video loop), `buttons` (pixel `rect` on the `canvas`, default 1920x1080, a text `label` or `images`, explicit `up/down/left/right` neighbours, `actions`, `visible_if`, `selected_if`), a `focus` (empty in a scene with no buttons, a still screen) and a `back` handler. The pop-up is a scene with `overlay: true`, drawn over playing video. Optional, as Blu-ray menus have them: `intro` (a clip played before the scene appears; once per insert, or every time with `intro_every_time`), `timeout` (`{seconds, actions}`: run when nothing is pressed for that long), `fade_in` / `fade_out` (seconds the buttons and graphics take to fade in when the scene appears and out when it's left). |
| `theme`, `canvas` | Text button colours and font; the menu coordinate space. |

Actions: `play`, `resume`, `goto`, `set`, `close_popup`, `back`, `if`. Conditions: `eq`, `not`,
`all`, `any`, `can_resume`, `watched`. Unknown fields are rejected (`deny_unknown_fields`).

## Codecs and `requires`

Matroska, any resolution and aspect ratio (archival 480i stays as encoded), and any codec, as
long as the disc says which ones a player must have:

| | Codecs (`requires` name) |
| --- | --- |
| **Baseline**: every player plays them; never listed | video `av1`; audio `flac`, `opus`, `lpcm`; subtitles `srt`, `ass`, `pgs`, `vobsub` |
| **Declared**: `"requires": ["codec:hevc", ...]` | video `hevc`, `h264`, `vp9`, `mpeg2`; audio `aac`, `ac3`, `eac3`, `dts`, `truehd` |

The list is `video/ndu-core/src/registry.rs` (with each codec's Matroska `CodecID`).

- **Profiles** name a set of codecs a player supports, so players and discs can say which
  generation they are (2026-11-04). **NDV 1.0** is the baseline above: AV1; FLAC, Opus,
  LPCM; SRT, ASS, PGS, VobSub. A later NDV 2.0 (say AV2 and a newer audio codec) is a new
  profile: an NDV 1.0 player refuses a `"profile": "NDV 2.0"` disc up front.
- **A standard disc** uses only baseline codecs, so its `requires` is empty and it plays on every
  NovaDisc player, including one built with open codecs only; it says `"profile": "NDV 1.0"`.
  `novadisc-maker check --standard` says whether a disc is one.
- **Any other disc** works like a burned MKV: H.264, HEVC, AC-3, whatever its author likes, on
  any player that has those decoders.
- **Players refuse up front.** Before showing the menu, the player checks every `requires` entry
  against the decoders it actually has (novadisc-video asks its mpv), and shows which are
  missing: "This disc needs hevc, which this player can't play". Never a failure mid-episode.
- **The streams must match.** `novadisc-maker` reads each MKV's tracks (playlists and menu
  loops): `check` reports a codec that isn't baseline and isn't in `requires` as an error, and
  `requires <disc> --write` sets `requires` to exactly what the streams use (`new-video` does it
  by itself). The player doesn't read the streams before playing: on a BD-R that would be a seek
  per file.

**A disc without `scenes`** is valid: the player builds an automatic menu from `groups` and
`titles` (main title first, 2 columns × 10 rows per page).

## Behaviour

- `goto` a non-overlay scene during playback stops playback and keeps the resume point; the
  pop-up doesn't pause; a title's `on_end` defaults to the scene that started it.
- A title is **watched** when it plays to its end (which clears its resume point). The resume
  point is (title, position on its timeline), saved every 10 s and on stop. Variables (track
  choices) are kept per disc; values no longer valid fall back to the disc's defaults.
- Timeline `events` fire only on forward playback, not on seeks.
- **`player_language`** is a built-in, read-only variable: the viewer's language as the player's
  language setting gives it, an ISO 639-2 code like `eng` or `jpn` (the form MKV track tags use),
  or `""` when the player has none. Like a Blu-ray player's language registers, it lets a disc
  pick its default tracks: `first_play` can test it with `eq` and `set` `audio` or `subs`. A disc
  may not declare it in `vars` or `set` it; it is never saved.
- **Menus behave like Blu-ray menus:** a scene remembers the button last focused in it, for as
  long as the disc is in; OK shows the button's `active` picture for a moment before its actions
  run; a scene's graphics fade in and out as `fade_in`/`fade_out` say; the pop-up toggles with
  Start and keeps its own focus.

## In a player

Every player brings its own video player; the standard describes the disc, not the player.
A player keeps resume points, watched titles and variables per disc `id`, on its own storage
(never on the disc or a memory card).

**Suggested gamepad mapping** (a player may choose its own): D-pad / left stick move, A OK, B
back, Start pop-up menu, Back (Select) top menu, Y skip to main, X play/pause, LB/RB
previous/next chapter. In plain playback (no menu on screen), A pauses and left/right seek 10 s.
Start and Back act on release, and not when the other one was pressed meanwhile (so a player's own
button combination never fires a disc button).

**Suggested keyboard:** arrows, Enter/Space, Esc/Backspace, Tab or p pop-up, Home or t top menu,
m main, k pause, PgUp/PgDn or [ ] chapter.
