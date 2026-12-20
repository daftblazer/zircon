# novadisc/

The disc code Zircon builds on: reading and making game discs and memory cards.
Formats are described in `../docs/` (`disc-format.md`, `console-protocol.md`,
`disc-kits.md`, `test-discs.md`).

```
crates/protocol/          console protocol messages and the game config
crates/media/             novadisc.toml, card.toml, recipes, medium detection
sdk/                      the game SDK for native ports (Rust with a C ABI; header from cbindgen)
tools/novadisc-maker/     build a disc from a kit or a folder, check media, make cards
tools/marks/              the disc-label marks
tools/make-udf-image.sh   UDF image of a disc folder
conformance/              make.sh builds the test discs and cards; the test games' sources
```

## Build and test

```sh
cargo build --release
cargo test
cargo clippy --all-targets
```
