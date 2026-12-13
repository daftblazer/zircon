# The console's look

The screens are drawn by `zircon-ui` (`ui/`), an iced app over `zircon-console`: one set of
screens, in one built-in look. There are no loadable themes any more (the theme folders went
with the Qt shell, stage 11b); the player's choices are the **mode** and the **accent colour**.

## The look

The look itself (tokens, layouts, glass) is `docs/ui-design.md`; this page is how it is built.

Two palettes and one accent colour, all in `ui/src/theme.rs`; every screen is the same for every
combination. The player picks them in Settings > Appearance (Mode: Dark or Light; Accent colour:
White, Red, Orange, Yellow, Green, Teal, Blue, Purple or Pink); the console keeps them in
`console.toml` and sends them with the settings (Dark and White by default).

- **Dark**: the lattice ground (`#0f0f13` mixed towards a cool `#9fb4d8` light from the upper right,
  with a vignette), white text, text-coloured plates at 7 %.
- **Light**: the same recipe on `#e6e7ee` with white light, near-black text (`#16161a`); the white
  accent is near-black there.
- **The lattice** (`ui/src/gfx.rs`, `ground.wgsl`, `backdrop.wgsl`): the ground's light is computed per
  pixel (a falloff from the upper right, a glow, a vignette), with facets 210 units wide of slightly
  different brightness and hairline edges. Every full-screen screen has it; dimming quiets it. The
  ground is dithered in the shader so it does not band on an 8-bit TV. A coloured accent adds a faint
  tint of itself to the light.
- **Glass** (`pane.wgsl`, `widgets::glass`, `glass_over`): panes over the lattice draw its smooth light
  without the facets, the tint and the edge hairline in one rounded-rectangle shader. Over a disc's
  label art (blurred once when the disc is read, `images::decode_blurred`) and over a game they are a
  plain tint and the edge. The walker's software path draws a flat colour of the same ground.
- **Accent**: the focus plate, the current-place bar, meters, a toggle that is on, the primary button
  and the gem; text on it is `#140c0d` or white, whichever contrasts more. Warnings are amber.

The font is Open Sans (`ui/assets/fonts`, OFL). Sizes are in units of a 1080-high screen.

The **first-boot and installer screens** always use Dark and White: they come before any choice.

## Home and the start of a disc

Home is calm: the lattice, the gem, "Insert a disc" and one quiet line; the memory card's status
pill at the top right and a hint pill at the bottom. A disc that is in (or being read, installed or
loaded) is one wide glass pane over the disc's blurred label art: the round label at the left, the
title at the right and a plate with the state, a meter, the amounts and where the saves go. The label
spins up when A is pressed (`visuals::Start`).

## The dock and the overlay window

The quick dock (`ui/src/overlay.rs`, behaviour in `docs/zircon.md`) is drawn in the UI's second
window, the overlay: transparent, as big as the screen, taking no pointer input. It also draws mouse
mode's label and cursor. The dock is a glass panel 660 units wide at the right edge (a tint over the
game at about 78 %, no blur: the overlay cannot see the game's picture); see `docs/ui-design.md`.

## The walker

`tests/uiwalk OUTDIR` presses every key on every screen in both looks (headless, iced_test's software
renderer, where shader widgets are approximated with canvas shapes), reports dead keys and screens
it cannot get back to, and writes a picture per screen and a contact sheet per look; the last line
is `walk problems: N`. The scenarios (`ui/src/walk.rs`) cover every screen, the boot, a toast, the
first-boot and installer pages, the dock (with and without gamescope) and the card picker.
