# rt-multiplayer

Peanuts Multiplayer runtime logic: shared helpers, Peanuts Online, and (reserved) Peanuts Local.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_multiplayer.h` (cbindgen, checked by `tests/header.rs`) |
| Modules | `shared/` (UTF-8 BMP name sanitization), `online/` (TLS SPKI pin trust policy, friends list, presence state, JNI bridge), `local/` (reserved for future Peanuts Local migration) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-multiplayer --locked
```

## Credits

Designed and built by @davdxpx.
