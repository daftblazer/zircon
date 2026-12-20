# Zircon update media

Zircon's own update drives and the package files they carry, format version **1** of the
`.hpkg` file. This is not part of the NovaDisc standards: a game disc carries no updates, only a
drive made for Zircon does.

In practice a package is a **system image**, installed from a drive or a network address. Two more
kinds exist in the format: `theme` packages still install, but nothing shows them (the shell has one
built-in look), and `shell` packages were never built. What is said about themes below is how any
such smaller package behaves.

## Offline first

Everything the console updates can come from a plugged-in drive. No feature needs a network.

- **Update drive:** a USB stick or SD card with `updates/*.hpkg` files on it. Plugging it in
  updates the console. Game discs are not update media: Zircon doesn't look for `/updates/` on
  them.
- **Sneakernet:** copy `.hpkg` files from one drive to another.

## A drive is its files

There is no index, no marker file and no side file. (`zircon-repo` also writes an `index.toml`
beside the packages, for a network source; a drive ignores it.) A drive is update media when it
has at least one `updates/*.hpkg`; every package carries everything needed to judge it:

- Put a package on a drive by copying the file into `updates/`; take it off by deleting the file.
- Several versions of the same thing can sit side by side: the console installs only the newest
  version of each (`kind`, `id`), and never one that isn't newer than what it has (no downgrades),
  so an older file left beside a newer one is simply not chosen.
- A file that can't be read (cut short, not a package) is skipped and logged; the others still
  work. Hidden files (`._x.hpkg`, which macOS leaves on exFAT) aren't packages.

`tools/zircon-repo` makes them (`keygen`, `pack`, `check`), see "Making packages" below.

## The `.hpkg` file

One file is the package, its signer's public key and a signature over everything before the
signature. All integers are little endian.

```
offset          size   what
0               8      magic "HPKG\0\0\0\1" (the last byte is the layout's version)
8               4      H: header length (1 to 65536)
12              H      header: TOML (below)
12+H            P      payload (P = header.payload_size)
12+H+P          57     the signer's minisign public key: 56 base64 characters and "\n"
12+H+P+57       S      the signature: a minisign signature file's text (4 lines)
end-4           4      S (1 to 4096)
```

The signature covers bytes `0 .. 12+H+P+57` (magic, header, payload, key). It is minisign's
prehashed Ed25519 (BLAKE2b-512 of the data, then Ed25519), which a reader computes in one
streaming pass, so a multi-gigabyte system image is checked without being held in memory; the
file's sizes must add up exactly (`12+H+P+57+S+4` is the file's length), so nothing can be
appended. The trusted comment of the signature is free text for people (`minisign -V` shows it);
the console ignores it beyond the signature check.

The header:

```toml
kind = "theme"            # theme, shell, system
id = "night"
version = "1.2.0"         # dotted numbers
arch = "x86_64"           # x86_64, aarch64; "any" for themes
signer = "Zircon"       # who made it, as shown in "Trust updates from ..."
requires = ["theme:default>=1.0.0"]   # optional
payload_size = 52428800
```

Listing a folder reads three small pieces of each file (header, key, signature), never the
payload; the signature is checked when something is installed.

| Kind | Payload | What it installs | Where |
| --- | --- | --- | --- |
| `theme` | an uncompressed tar of one folder | a theme (not used by the shell any more) | `$XDG_DATA_HOME/zircon/themes/<id>/<version>/` |
| `shell` | (a Flatpak bundle on desktops/SteamOS) | the shell itself | not built |
| `system` | an OCI archive of the bootc image, as it is | an appliance OS image | staged with `bootc switch --transport oci-archive`, applied on the next reboot |

**A folder payload** is a tar holding one folder: the
theme (`theme.toml`). Its manifest's id, version and arch must match the header, or the package is
refused.

**A system payload** is the appliance's whole OS: the bootc image saved as an OCI archive
(`podman save --format oci-archive`), itself the payload (no folder inside). Its image config
carries the labels `zircon.system.id` (the header's `id`, `zircon` for the project's image)
and `org.opencontainers.image.version` (its version); its `architecture` (`amd64`, `arm64`) is
the header's arch (`x86_64`, `aarch64`). `zircon-repo pack <file.ociarchive>` reads all three.
Only an appliance installs one, and only as an update of the system it runs (the same id, a
newer version); see "System updates" below.

**`requires`** entries are `<kind>:<id>` or `<kind>:<id>>=<version>`. A package installs only
when each is met by something installed or by another package being installed with it.

Games are not installed this way: they are installed from their discs (`docs/zircon.md`, "Installs").

## Making packages

```
zircon-repo keygen --name "Owner"                      a signing key (~/.config/zircon-repo)
zircon-repo pack <thing> --key <file.key> -o <drive>/updates
zircon-repo check <drive>/updates                      verify every package against its own key
```

`pack` takes a theme
folder (`--id` names it, default its folder name) or a system image (`.ociarchive`), and writes
`<out>/<kind>-<id>-<version>-<arch>.hpkg` (replacing one made before with the same name).
`--signer` overrides the key's name. For a system image from the image build:
`zircon-repo pack zircon-<version>-<arch>.ociarchive --key <file.key> -o <drive>/updates`.

`pack` also rewrites `<out>/index.toml`, the listing a network source needs (see "Network");
`zircon-repo index <folder>` writes it for a folder of packages that were copied in by hand.

## Trust

A drive anyone can plug in must not be able to run code on the console without the person at it
saying so. For themes (system packages are decided apart: "System updates" below):

- **Every package is signed** (Ed25519, minisign format). Nothing installs on a checksum alone.
- **A key is asked about once.** The project's key is built in (once it exists; none is yet).
  Every other key is unknown until the user trusts it: the first time a package signed by an
  unknown key is on a drive, the console asks "Trust updates from <signer>?", showing the key's
  fingerprint (its minisign key id, 16 hex digits) and what it signed on that drive; one question
  per key, however many packages. A yes is kept (`<data>/trusted-keys.toml`, the key under the
  signer's name) and the key is never asked about again. A no installs nothing from it, and the
  drive asks again when it is inserted again.
- **A changed key blocks.** A package whose signer name matches a trusted key's name but whose
  key is another asks again with a warning that the key changed; saying yes replaces the old
  key.
- **The signature is the file's own**, so a package copied to another drive stays signed by the
  same key and is just as trusted (or not). The signer name in the header is only a label: trust
  follows the key.
- **Unsigned packages** don't exist in this format; a file without a valid signature is refused.

## When updates happen

- **Never during play.** Updates are checked and installed on the insert screen (or before a
  game starts, when that game needs them).
- **Automatic for updates:** a newer, signed version of something already installed (a
  theme) installs by itself, with a progress screen and a summary ("Updated: night
  1.2.0"). Settings can switch this to "Ask" or "Off" (`updates = "auto" | "ask" | "off"`
  in `<data>/console.toml`; "Off" ignores media entirely).
- **A medium is checked once per insertion**, when it's inserted (or, during play, after the game
  ends); the boot drive's update partition once, at start. An answer of "No" holds until the
  medium is inserted again.
- **Asked for new things:** packages for things not yet installed (a theme) install
  after one confirmation.
- **System and shell updates** always ask, because they need a restart.
- **Never downgrades** automatically. The previous version of each package stays installed until
  the new one has launched successfully once, and comes back if it doesn't: a new install gets
  an `.unproven` file in its folder. The first game that reaches `ready` with it removes the file
  (and older versions beyond the previous one); a game that fails to start with it marks it
  `.failed`, and the console then uses the previous version as if the new one weren't there. A
  game without the SDK counts as ready the moment it starts, so for it the test is how it ends:
  quitting (or ending normally) proves the new version, a crash sets it aside.
- Disk space is checked first; older versions beyond the previous one are removed.

## System updates (appliance)

A system package changes the whole OS, so it is decided apart from the trust store:

- **No signer is required.** Any system package whose signature holds installs, whoever made it:
  the signature only proves the file is the one its maker packed, so a damaged or altered file is
  refused. No image is locked to a key, so a lost key strands nobody: a maker who loses one makes
  a new one. The console's question shows who signed it ("From "<signer>", key <id>"), and the
  person at the console decides. The trust store in the console's data folder doesn't count
  (there is no "Trust updates from" question for a system package).
- **The update PIN keeps strangers' drives out.** An owner who doesn't want anyone with a drive
  to update the console sets a PIN (below); the question then asks for it before anything is
  staged.
- **A root helper installs it, and decides everything itself.** The console only asks it to look
  at a medium (`zircon-system-update@<medium>.service`, which polkit lets the console's user
  start and nothing else). The helper (`zircon system stage <medium>`) reads the medium's
  `updates/*.hpkg`, picks the newest system package for this image's id and CPU that the
  image accepts (above), copies its
  image to `/var/lib/zircon/system-update/` while checking the signature over the whole file in
  that same read (so the copy is exactly what was checked), checks the image's labels against the
  header, then stages it (`bootc switch --transport oci-archive`) and deletes the copy. It writes
  what happened to `/run/zircon/system-update-status` for the console, and how far it is
  (step and fraction, while it runs) to `/run/zircon/system-update-progress`, which the update
  screen shows (`docs/zircon.md`, "System update progress"). The helper doesn't ask for the
  PIN itself: the console asks before it starts the helper (see "The update PIN").
- **Always asks, then restarts.** The console asks before installing ("Install a system update?
  The console restarts to finish"), even with automatic updates, then the update PIN when one is
  set, and restarts when it's staged.
- **Rolls back when the new system doesn't reach the shell.** The helper records the staged image
  in `/var/lib/zircon/system-update.toml`. On the next boot `zircon-boot-check.service` sees
  that the new image booted and waits (2 minutes) for the console to report that its insert screen,
  or a screen in its place (a question about a drive, an install under way), was reached, or that a
  game plays (`/run/zircon/shell-ready`). If it doesn't come, it runs `bootc rollback` and restarts
  into the previous image. Either way the console says so on the insert screen once
  (`/run/zircon/system-update-result`).
- **The bootloader falls back when the new system never gets that far** (a kernel that doesn't
  boot, an initramfs that can't mount the system). After staging, the helper sets
  `zircon_tries=3` in GRUB's environment (`/boot/grub2/grubenv`, through
  `/usr/libexec/zircon/boot-env`) and puts the image's counting snippet in
  `/boot/grub2/custom.cfg`, which GRUB's config already sources. Each start counts down; at 0
  GRUB boots entry 1, the previous system. A failed boot restarts by itself (kernel arguments
  from `/usr/lib/bootc/kargs.d`: `panic=10`, `rd.shell=0 rd.emergency=reboot`,
  `systemd.crash_reboot=1`); a boot that hangs needs the power button, and that counts as a try
  too. The boot check then sees the previous system running from the fallback entry (`ostree=…/1`
  on the kernel command line), makes it the default again (`bootc rollback`) and clears the
  counter. It clears the counter whenever the new system is kept or undone. If the previous
  system is running as the default instead, the update was never put in place (the power went
  before the restart finished it): the console says to install it again, and nothing is undone.

## The update PIN

Off by default. Settings > System > Update PIN sets a four-digit PIN; when it is set, the two
things a drive can do to the system itself ask for it after their question's yes:

- **a system update** ("Install a system update?", then "Enter the update PIN"), before the root
  helper is started;
- **allowing remote debugging** ("Allow remote debugging from this key?", then the PIN), before
  the key is handed to the helper (debug mode is root, so it would otherwise be a way around the
  PIN).

Themes don't ask for it (they can't change the system, and they have their own trust question).

- **Entering it:** four digit boxes. Up and down change the digit under the cursor, left and right
  move, A on the last box (or Enter) confirms, B cancels; a keyboard's number keys type digits.
  Digits already passed show as dots. A wrong PIN says "Wrong PIN" and clears the boxes; after
  three wrong tries the question ends as a "Not now" (the drive asks again when it is inserted
  again; the third wrong one says "Wrong PIN three times" first). Cancelling is a "Not now" too.
- **Setting it:** Settings > System shows "Update PIN: Off"; choosing it asks for a new PIN twice
  (the second must match). With a PIN set there are two rows: "Update PIN: On" (change it) and
  "Turn off update PIN", each after the current PIN.
- **Kept:** in `<data>/console.toml` as `update_pin = "<salt hex>:<hash hex>"`: SHA-256 over a
  random 16-byte salt and the four digits, never the digits themselves. No line: no PIN.
- **Limit:** like the debug confirmation, this stops a stray drive, not a hostile game: the
  settings file belongs to the console user, as games do. Four digits can be guessed by someone
  with time at the console; three tries per insertion only slows that down.
- **Forgotten:** if remote debugging is already on, delete the `update_pin` line over SSH.
  Otherwise reinstall the system (saves on memory cards are untouched; internal memory is wiped).

## Network

The same signed `.hpkg` files can come from an HTTP(S) address instead of a drive. Nothing
touches the network unless a person has set an address.

- **The address** is a folder, laid out exactly like a drive's `updates/`: the packages and an
  `index.toml` beside them. It is set by inserting a drive with a file `zircon-update-source.txt`
  (the first line is an `http://` or `https://` address, no login in it); the console asks "Fetch
  updates from this address?" with the address on screen, once per insertion, and keeps a yes in
  `<data>/console.toml` (`update_source`). Settings > Updates shows it (Update address) and forgets it. A
  text entry would not be usable with a pad, which is why it travels on a drive.
- **The listing** is `index.toml`: one `[[package]]` per file with `file`, `size`, `kind`, `id`,
  `version` and `arch` (a file name is letters, digits and `._+-`). `zircon-repo pack` keeps it
  current. It is only a hint for choosing what to download: the package's own signed header
  decides, and a package that doesn't match its line (or is bigger than it says) is refused.
- **What is fetched:** only the newest version, for this CPU, of something already installed
  (the running system included) that is newer than what is installed. Nothing new is fetched
  unasked: a new theme comes on a drive. The packages go to
  `<data>/update-cache/updates/`, which the console then treats like a medium: the same trust
  store, the same questions, the same installs, and a system package is staged by the root helper
  (`zircon system stage <cache>`) that checks it again, by the same rule, on its own
  copy. **The server is never trusted:** a download is checked in full (the whole-file signature,
  the header against the listing) before it appears in `updates/` under its own name, and the
  trust decision is the same as for a drive.
- **Partial downloads** live in `<name>.hpkg.part`, which no scan reads. A broken transfer keeps
  what came; the next check resumes it with a `Range` request (a server that won't resume gets a
  fresh download). Only a verified file is renamed into place. A refused package is deleted and
  reported; older files and strays in the cache are removed at each check; the copies are removed
  once installed or staged, and everything when the address is forgotten.
- **When:** at each start of the console when updates are not "Off" (in the background, silently,
  except for questions and refused packages), and on demand with Settings > Updates > Check for updates
  (which says what happened, including an unreachable server; that is never an error screen).
  Never during play. The answers work as for a drive: an update installs by itself under
  "Automatic" (a system update always asks), everything asks under "Ask".
- **Plain HTTP** is allowed: the packages' signatures carry the integrity, so the transport adds
  privacy only. A redirect is followed; timeouts are 10 s to connect and 30 s without a byte.

## Debug mode

A person who needs logs from a console that has no way to pull its drive can allow one SSH key.
Off by default: the image carries sshd but it is disabled and nothing listens until debug mode is
on.

- **Allowing:** a drive with `zircon-debug.pub` (one OpenSSH public key line: `ssh-ed25519`,
  `ecdsa-sha2-nistp256/384/521` or `ssh-rsa` of 2048 bits or more; no options such as `command=`,
  no second key, no certificates or `sk-` keys) in its root. The console shows "Allow remote
  debugging from this key?" with the key's fingerprint and comment, once per insertion (pad A or
  B), then the update PIN when one is set ("The update PIN"). A file that isn't a plain key says so and asks nothing;
  the key that is already allowed isn't asked about again.
- **Doing:** the console writes the key to `/run/zircon/debug-key.pub` and starts
  `zircon-debug@enable.service` (polkit lets the console user start that one unit and
  `zircon-debug@disable.service`, nothing else). The root helper `zircon debug enable` checks
  the key again (reading the request without following links), makes it the only line in the
  root-owned `/etc/zircon/debug_authorized_keys` (never `~/.ssh`: root writes nothing the
  console user or a game can redirect), adds the
  console user to `systemd-journal` (copying the group from `/usr/lib/group` into `/etc/group`
  when only the image has it), writes `/etc/ssh/sshd_config.d/10-zircon-debug.conf` (public key
  authentication only from that file, no passwords, no root login, `AllowUsers zircon`, no
  forwarding), writes `/etc/sudoers.d/zircon-debug` (the console user may become root without
  a password while debug mode is on) and
  runs `systemctl enable --now sshd.service`. A failure leaves nothing on.
- **Root:** debug mode is the console's unlock. Whoever holds the allowed key can log in and
  `sudo` anything, so a broken updater or system file can be repaired without reinstalling.
- **Development programs:** `sudo zircon debug push FILE...` takes newly built copies of
  Zircon's own programs (`zircon-ui`, `zircon`, `zircon-input`; nothing else)
  into `/var/lib/zircon/dev/bin`, gives them the system files' SELinux labels and bind-mounts
  them over the read-only system's files. `zircon-dev.service` (`zircon debug apply`) puts them
  back in use at every start, before the session. They are dropped (`zircon debug clear`, or by
  themselves) when debug mode is switched off and when the system's version is no longer the
  one they were pushed onto, so an installed update always runs exactly what was built.
  `scripts/dev-push.sh HOST` builds the programs in the image's build environment, pushes them
  and restarts the session: a change reaches the console in about a minute, with no image.
- **Seeing and stopping:** Settings > System > Remote debugging shows On with the console's addresses
  (read from the network interfaces) and switches it off: the helper removes the key and the
  drop-in and the sudo rule, drops the development programs, takes the user out of
  `systemd-journal`, ends the SSH sessions, and disables and stops
  sshd. The console reads "On" from `/etc/zircon/debug_authorized_keys` existing (the drop-in folder is root-only on Fedora).
- **Limit:** a game runs as the console user and could write the key file and start the unit
  itself, as it could press the screen's button. The confirmation is protection against a stray
  drive, not against a hostile game. The journal is persistent (`/var/log/journal`), so `journalctl`
  over SSH shows earlier boots.

## Tests

`tests/updates-test.sh` (themes from drives, trust, a damaged package, newest-wins) and
`tests/system-update-test.sh` (system images, the root helpers, rollbacks, a system update over
HTTP from a local server including a tampered package and an unreachable server, debug mode with
the real helper on files in a temp folder) drive the real console; the format's unit tests (tampered payload, tampered header, swapped key, unknown key,
older-than-installed, cut-short and extended files) are in `backend/updates/src/tests.rs`.
