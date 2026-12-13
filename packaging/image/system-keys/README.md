# System update keys

Public minisign keys (`*.pub`) allowed to sign system updates for images built from here. They
are copied into the image at `/usr/lib/zircon/system-keys/`; the console accepts a system
update only if one of them signed it (`docs/repository-format.md`, "System updates").

An image built without keys never installs a system update from a drive. To add the
key you sign update drives with (OpenDisc Studio and `zircon-repo` keep theirs in
`~/.config/zircon-repo/`), copy its `.pub` here and commit it. Never put a secret key here.
