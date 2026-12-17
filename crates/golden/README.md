# golden

The parity bar of the build engine: synthetic inputs (no game data) run through the Python tool and its Rust replacement, and the outputs must be equal byte for byte, with the time each took.

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib (tests) |
| C header | none |
| Takes the place of | nothing: it decides when a Python tool may go |
| More | [build-engine.md](../../peanuts-docs/development/core/build-engine.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p golden --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. Its SPIR-V pass parity tests are partly by Shape6253.
