# Making a disc

This page makes a game disc by hand, from a game you have as a folder, and burns it. The format
itself is in `disc-format.md`.

What you need:

- **The game as a folder that runs by itself, offline.** Copy it somewhere, start its program,
  and it plays without a launcher or a login. That is the whole requirement.
- **A burner and a blank disc** the game fits on: DVD (4.7 GB), BD-R (25 GB), BD-R DL (50 GB) or
  BD-R XL (100 GB). Too big for yours? See "A game that doesn't fit" below.
- **`mkudffs`** (the `udftools` package) and **udisks2**, for making the disc image.
- **The disc maker**, built once:

  ```sh
  cd novadisc
  cargo build --release -p novadisc-maker      # target/release/novadisc-maker
  ```

## 1. Lay out the disc

Point the maker at the game folder and at a new, empty folder for the disc. `--launch` names the
platform and the program that starts the game, as a path inside the game folder.

```sh
novadisc-maker new-game ~/discs/my-game \
    --title "My Game" \
    --version 1.0 \
    --from ~/Games/MyGame \
    --launch platform=windows-x86_64,exec=MyGame.exe
```

Platforms are `windows-x86_64` and `linux-x86_64`. A game with both a Windows and a Linux build
can have one `--launch` for each; the console prefers the Linux one.

The disc folder now holds:

```
novadisc.toml      what the disc is: id, title, version, how to start it
game/              your game, copied as it was
```

## 2. The id

`novadisc.toml` has an `id`. Saves on a memory card belong to an id, so every copy of the same
game must carry the same one: if you make the disc again later, give it the id it had
(`--id ...`), or its saves won't be found.

Without `--id` the maker invents one (`uuid:...`). For a game from a store, use the store's own
number so that anyone's disc of that game has the same id: `novadisc-maker id ~/Games/MyGame`
prints it when the copy says what it is.

## 3. Art (optional)

Put PNG files in an `art/` folder next to `game/`. All are optional.

| File | What it is | Size |
| --- | --- | --- |
| `art/title.png` | the game's logo, shown in place of its name | at most 2048 x 2048 |
| `art/backdrop.png` | a wide picture behind the title | 16:9, 1920 x 1080 to 3840 x 2160 |
| `art/icon.png` | a square icon, shown with the saves | 256 x 256 to 1024 x 1024 |
| `art/label.png` | the picture printed on a disc | 2835 x 2835 |

## 4. Check it

```sh
novadisc-maker check ~/discs/my-game
```

It reads the manifest, looks for every launch program in `game/` and checks the art sizes. `OK`
means the console will take it. Fix everything it reports now: a burnt disc can't be changed.

## 5. Make the image

```sh
novadisc/tools/make-udf-image.sh ~/discs/my-game my-game.udf "MY_GAME"
```

This writes the folder into one UDF image file, the filesystem optical discs use. The last
argument is the disc's label, the name a PC shows for it.

## 6. Try it before you burn (optional)

Blank discs cost money, and the image can be tried first. Write it to a spare USB stick, which
erases the stick, and plug that into the console: it is read exactly as the disc will be.

```sh
sudo dd if=my-game.udf of=/dev/sdX bs=4M conv=fsync status=progress
```

## 7. Burn it

Burn `my-game.udf` as an image (not as a file on a data disc). From a terminal, with the blank
disc in the drive:

```sh
growisofs -dvd-compat -Z /dev/sr0=my-game.udf
```

`growisofs` is in the `dvd+rw-tools` package and burns DVDs and Blu-rays alike. Any burning
program's "burn image" does the same.

## 8. Play

Put the disc in the console's drive. The first time, the console installs the game from it to
internal storage; after that it starts at once, as long as the disc is in.

## A game that doesn't fit

A game can be packed, split over several discs, or both ("Parts" in `disc-format.md`). The console
unpacks it when it installs and asks for the next disc by itself; afterwards any disc of the set
starts the game. The maker doesn't do this for you yet: lay the disc out with `new-game`, then
change it by hand. To pack a whole game onto one disc:

```sh
cd ~/discs/my-game
find game -type f -printf '%s\n' | awk '{s += $1} END {print s}'    # the part's size
mksquashfs game game.squashfs -comp zstd -Xcompression-level 19 -b 1M -all-root -no-xattrs
rm -r game
```

and add the part to the end of `novadisc.toml`:

```toml
[[part]]
path = "game.squashfs"
size = 36100000000                   # the sum of the file sizes before packing
```

Games whose files are already compressed shrink very little, so try it before counting on it.
`novadisc-maker check` knows parts and checks the result.

## A stick instead of a disc

A console without an optical drive takes the same thing on a USB stick or SD card: either the
image written to it as in step 6, or the disc folder's contents copied onto a stick formatted
exFAT.

## Windows games that need setting up

Some Windows games expect what their installer would have done: registry values, a particular
DLL. A disc carries that itself: the launch entry's `registry` field names a `.reg` file in
`game/` that the console imports before starting ("Registry files" in `disc-format.md`).

## Memory cards

A memory card is a USB stick the console formats itself: plug one in and choose "Format a
drive" in the save manager (Settings > System). It erases the stick. Without a card, saves stay on the console and can be moved to a card later.

## Kits

Laying a disc out by hand is fine for your own shelf. A **kit** (`disc-kits.md`) is a recipe that
does the same steps for one particular game, so that everyone who builds from it gets the same
disc with the same id:

```sh
novadisc-maker build --from ~/Games/MyGame path/to/kit ~/discs/my-game
```

A kit names the files it expects by their hashes and refuses a copy that differs, so it only
works with the version it was written for.
