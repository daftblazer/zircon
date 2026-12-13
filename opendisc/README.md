# opendisc/

The disc code Zircon builds on: reading and making game discs, memory cards and video discs.
Formats are described in `../docs/` (`disc-format.md`, `console-protocol.md`, `video-format.md`,
`disc-kits.md`, `test-discs.md`). This folder was the separate `opendisc` repository until
2026-12-08.

```
crates/protocol/          console protocol messages and the game config
crates/media/             opendisc.toml, card.toml, recipes, medium detection
sdk/                      the game SDK for native ports (Rust with a C ABI; header from cbindgen)
video/odu-core/           video disc types, validation and navigator
tools/opendisc-maker/     build a disc from a kit, check media, make cards and video discs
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
