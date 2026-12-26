# Zircon's look

Decided 2026-12-10 from mockups. The example is Carbide's Lattice language (glass chrome, soft
plates, hairlines, quiet labels), changed for a TV seen from the couch and in two places on
purpose: **everything is frosted glass** (no solid sheets) and **the accent is white**.
Minimal, clean, modern. Nothing here changes what a screen does, only how it looks and is laid out.

All sizes are in units of a 1080-high screen (`u = height / 1080`).

## Rules

1. **Glass is the only material.** Every pane (sidebar, content pane, dialog, status pill, hint
   pill, the in-game panel) is frosted glass over what is behind it: the lattice backdrop, a
   disc's blurred label art, or the game. Boxes inside a pane are a lighter plate (text colour
   7 %, hairline 14 %), never a second solid surface.
2. **Plates, not boxes.** No borders around rows or controls. The place you are in (sidebar)
   is a plate of the text colour at 12 % with a 7 u accent bar at its left.
3. **Focus is a solid accent plate with dark text and icons** (white at 96 %, ink `#140c0d`).
   It is the one loud thing on a screen. Values on a focused row are ink at 75 %.
4. **The accent is a signal:** focus, the current-place bar, progress and meters, a toggle that
   is on, the primary button, the gem. Default accent: white (dark look), near-black `#16161a`
   (light look). The other accents stay selectable in Settings.
5. **Hairlines:** 1.5–2 u lines in the text colour: 10–12 % dividers inside panes, 20 % pane
   edges. No shadows inside panes; one soft shadow under a pane that floats over a game or a
   dimmed screen.
6. **Quiet labels:** section labels are small caps: 22 u semibold, letter-spacing 2.2, 60 %.
   Content text is never uppercase.
7. **Fewer things per screen.** No sub-captions under titles, no group labels in the sidebar.
   State is shown in passing: values at the right of rows, a thin meter under a drive, a
   status line at a pane's foot.

## Tokens

| Token | Value |
| --- | --- |
| Safe margin | 96 u from every screen edge (panes may start at 56 u) |
| Font | Open Sans (Light, Regular, SemiBold, Bold) |
| Body text | 32 u; secondary 26 u at 65–70 %; smallest text 22 u |
| Titles | pane title 52 u semibold; sidebar title 44 u semibold; home line 60 u; dialog title 46 u |
| Rows | 84 u tall at a 90–92 u pitch, radius 18; icons 36–40 u; text inset 32 u (90 u with an icon) |
| Tall rows | a row with a second line: 100–116 u, second line 24–26 u at 65–70 % |
| Radius | panes and dialogs 28; plates and rows 18; pills = half their height |
| Glass | backdrop blurred and tinted with ground `#16161a` 45–50 % (62–66 % over art; over a game about 78 % and no blur), plus text colour 2.5 %, edge hairline 20 % |
| Dim | 50 % black over the screen under a dialog |
| Meters | track text colour 14 %, fill accent; 4–6 u thin, 8–10 u for progress |
| Toggle | 80 x 42 u pill: accent when on (ink knob), text colour 20 % when off |
| Buttons | 88 u tall, radius 18: primary = accent with ink text; other = text colour 14 % |
| Key hints | ring 44 u (text colour 16 %, hairline 30 %) with a 23 u bold letter, label 27 u at 85 % |
| Motion | as before: time-based, plates and panes fade and slide; nothing new blocks the UI thread |

## Screens

- **Home (nothing inserted):** the lattice backdrop, lit with a cool white-blue light from the
  upper right (`#9fb4d8` mixed into `#0f0f13`), a vignette. The gem (250 u, accent line, soft
  glow) with "Insert a disc" (60 u) and one quiet line under it. Top left: ZIRCON, 26 u
  spaced caps at 60 %. Top right: the status pill (card name, a thin free-space meter, free
  space, a hairline, the clock). Bottom centre: a hint pill.
- **Notices** ("Saved to Memory Card"): a 70 u pill; on the home and loading screens centred at 805 u,
  between the Play button and the hint pill (never by the status pill), elsewhere at the top.
- **Disc inserted / installing / loading** (no pane, no round label): the ground is the disc's
  `art/backdrop.png` "soft" (cover fit, blurred 1.1 % of the width, brightness 55 %, a faint dark
  band behind the title; it fades in when decoded, off the UI thread). Without a valid backdrop
  the blurred, darkened label, without that the plain ground. The title logo (or title text,
  64 u) is centred, 250 u tall at most 900 u wide, top at 300 u. Home: under it a solid Play pill
  (accent fill, 78 u tall, an ink disc with the A in the accent colour, "Play" 34 u semibold in
  ink), and the Menu hint pill at the bottom. Installing: a 10 u meter 760 u wide, then
  "Installing  ·  22%" (31 u) and "8.2 GB of 36.1 GB" (24 u at 60 %). A set that needs its next
  disc: "Insert disc 2 of 3" (44 u semibold), a quiet 28 u line under it, and "Not now" (B) beside
  Menu in the hint pill. Loading, reading, saving:
  one quiet 31 u line ("Loading") under the title. The status pill stays at the top right.
- **Settings and every screen like it (Display, Sound, Controllers, Appearance, Storage,
  Updates, System, first boot, installer):** a glass sidebar pane (about 500 u wide) with the
  gem, the title and one row per place; a glass content pane filling the rest: its title, rows
  with values or toggles at the right, a foot with a hairline, a status line at the left and
  key hints at the right.
- **Saves:** the sidebar lists Internal and the cards, each with its free space and a thin
  usage meter; the pane lists that device's games as tall rows (art 84 u, radius 16; name;
  "when · size" under it).
- **Dialogs** ("Keep this display mode?", "Card A was taken out", update
  questions): a centred glass pane about 1040 u wide over the dimmed screen: title, one or
  two lines, a meter if something counts down, then rows or buttons, hints at the bottom right.
- **On-screen keyboard** (naming a memory card): a dialog with the text field, four rows of ten
  square keys (92 u) and a row of wide keys (Shift, Space, Delete, Done). The focus plate glides
  from key to key. X deletes, B leaves without a change.
- **In-game panel (Guide):** a glass pane 660 u wide at the right edge, full height inside the
  safe margin; the game keeps running at its left. Head: the game's art (88 u), title, where
  saves go, the clock; a hairline. Rows with icon, name and current value: Display, Performance
  (A steps the level, shown as three small bars), Controllers, Mouse mode, Saves, Reset game;
  a hairline; Quit game (eject icon) apart. No Resume row: B or Guide closes it. Display opens
  as a page inside the same pane (back chevron, "Display", "for this game"; frame rate limit,
  scaling, sharpness with a meter). Foot: hints.

## Glass, technically

- Over the lattice: the pane draws the backdrop's own light without its facet lines (the
  backdrop is procedural, so "blurred" is its smooth part), then the tint and the edge.
- Over disc art: the art is blurred once when the disc is read and is the whole ground; panes
  add tint and edge.
- Over a game: the panel is its own window and cannot see the game's picture, and nothing blurs it:
  tint at about 78 % and the edge. gamescope could blur the game under the panes, but it then draws
  every picture again (on the handheld 85 instead of 145 pictures a second, with the panel or the
  performance overlay up). Without the blur the panel costs almost nothing.

## Icons

One set, drawn for Zircon like the gem: a 24 x 24 grid, one stroke about 1.9 wide, round caps
and joins, no fills except small dots. They are tinted with the text colour, or ink on a focus
plate. No stock icon theme is used anywhere.

## Performance overlay

Zircon's own (it replaces MangoHud), drawn in the overlay window over the game, in the same
glass, font and accent: white numbers, no colour coding. Three levels, as the Performance setting
steps through them:

- **FPS:** a small pill in the top-left corner: the frame rate and "FPS".
- **Normal:** one slim bar (64 u tall) centred at the top: frame rate, a small frame-time line,
  CPU load and temperature, GPU load and temperature, memory, video memory (each "1.9 / 8 GB":
  in use and all), with hairline dividers between them.
- **Full:** one bar across the top from margin to margin (112 u tall): the frame rate in large
  type with the frame-time line, the picture line (render size, scaling, limit) under it, 1 % low
  and frame time; then CPU load and temperature with one thin vertical column per thread (a
  thread at 95 % or more is a solid accent column and is named under the columns; no
  per-thread percentages); then GPU with a thin meter; then a small table of memory and video
  memory in GB with the columns Game, System and Total (the first two add up to the third). With
  no game running only the total is shown. A handheld has one memory for all, so it has no video
  memory row (nor in Normal); the size of its memory stands over the row's name.

Stepping between levels is one bar changing shape (see Motion), never a cut.

Where the numbers come from (`ui/src/perf.rs`, read off the UI thread about twice a second): the
frame times from gamescope's own statistics queue (the one MangoHud's `mangoapp` reads; no
MangoHud is installed), processor load per thread from `/proc/stat`, temperatures from hwmon,
graphics load and video memory from the card's sysfs files, memory from `/proc/meminfo`. The
game's part (`ui/src/usage.rs`) is what the processes under the interface and gamescope's reaper
hold, their graphics memory from the driver's `fdinfo`. On a handheld, where graphics use the
system's memory, they count in the game's and the system's memory, and the
graphics load comes from `fdinfo` too. A
reading the machine does not offer is left out, not shown empty. `tests/perf-test.sh` checks
them over a real game in headless gamescope.

## Motion

The UI must feel as smooth as a Quickshell desktop: everything that appears, leaves, moves or
changes size is animated, time-based (never per frame), at the display's refresh rate, and
interruptible (a new input retargets a running animation from where it is; it never waits and
never jumps).

- **Focus** glides: the accent plate slides and resizes from the old row to the new one
  (about 140 ms, ease-out); text and icons cross-fade their colour with it.
- **Panes** arrive with a short fade and a small slide or scale from where they come from
  (side panel from the right edge, dialogs scale from 96 %, about 180–220 ms); they leave the
  same way, faster. The dim under a dialog fades.
- **Screens** cross-fade and shift a little in the direction of travel (deeper = from the
  right, back = from the left); the sidebar stays put while the content pane changes.
- **Values** change in place: meters and toggles glide, numbers that step (a level, a limit)
  slide a short distance; progress never jumps.
- **Home:** the gem breathes slowly, and the boot animation brings it up in the same place, so boot hands over to home without a step; the disc drops in and spins up; the status pill's meter
  glides when a card goes in or out.
- **Performance overlay:** stepping a level morphs the pane (position, width, height, corner
  radius) while the old readings fade out and the new ones fade in; graphs and columns ease
  toward new values instead of snapping.
- Nothing may block the UI thread, and a frame during any animation must fit in one refresh
  interval (the p99 frame-time check).
