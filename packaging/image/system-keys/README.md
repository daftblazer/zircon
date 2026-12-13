# System update keys (optional)

An image built with no key here takes any intact system update from a drive: the console shows
its version and who signed it, and installs it only if the person at the console says yes. That
is the default, and what a shared image should be.

To lock your own images to your own key, so they install only system updates you signed, make a
key once and put its public half here:

    cargo run --release -p zircon-repo -- keygen --name "Your Name"   # in ~/.config/zircon-repo/
    cp ~/.config/zircon-repo/<name>.pub packaging/image/system-keys/

Images built after that are locked to it (`/usr/lib/zircon/system-keys/` in the image). Keep the
secret key safe: a console locked to a lost key takes no further system updates and has to be
reinstalled. `*.pub` files here are not committed; `KEYLESS=1 packaging/image/build.sh ...`
builds an unlocked image even with a key here. Never put a secret key in this folder.
