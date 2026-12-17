# rt-companion

The boundary between the core and its optional parts: the `PnCoreHostApi` v1 table of C function pointers an extension gets, the registry of runtime extensions (an extension that is off costs no thread and no frame time), and the parser of a kit's `profile/anchors.toml`.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_core_host_api.h` (cbindgen) |
| Takes the place of | nothing in C: it is the one way an extension reaches the host |
| More | [companion-and-extensions.md](../../peanuts-docs/development/core/companion-and-extensions.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-companion --locked
python3 -m unittest tests/test_wp20_companion_and_rewrite.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. The companion layer it serves comes from igawa6's Eden Duo.
