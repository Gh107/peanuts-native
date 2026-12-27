# rt-companion

The boundary between the core and its optional parts: the `PnCoreHostApi` v1 table of C function pointers an extension gets, the registry of runtime extensions (an extension that is off costs no thread and no frame time), and the parser of a kit's `profile/anchors.toml`. It also holds the ring of the game's frame times (`src/frametime.rs`) and draws the overlay's frame-time bars from it (`src/graph.rs`).

The RomFS provider (`src/nup.rs`) resolves paths across update and base layers and owns open handles. The host supplies validated images, NSP reads and the Zstd cache through `engine/host/nup_image.h`.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_core_host_api.h` (cbindgen); the frame times and the bars: `engine/peanuts/peanuts_frametime.h`, `peanuts_graph.h`, `peanuts_nup.h` |
| Takes the place of | `engine/peanuts/peanuts_frametime.c`, `peanuts_graph.c` and `peanuts_nup.c`; the extension API had nothing in C |
| More | [companion-and-extensions.md](../../peanuts-docs/development/core/companion-and-extensions.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-companion --locked
python3 -m unittest tests/test_wp20_companion_and_rewrite.py
python3 -m unittest tests/test_graph_old_c.py   # the bars against the old C
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
