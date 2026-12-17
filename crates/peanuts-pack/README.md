# peanuts-pack

The build engine on a computer: one command for what `libpeanuts_pack.so` does on the phone (`split-shaders`, `rewrite-nso`, `rewrite-pack`, `spv-pass`, `extract-archive`, `inspect-unityfs`, `inspect-uepak`) and for kits (`probe-kit`, `compile-profile`, `diff-kit`, `verify-feed`, `plan-overlay`).

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | binary (`peanuts-pack`) |
| C header | none |
| Takes the place of | calling the Python tools one by one |
| More | [build-engine.md](../../peanuts-docs/development/core/build-engine.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p peanuts-pack --locked
python3 -m unittest tests/test_rust_pack_bridge.py tests/test_packservice_rust_cutover.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time.
