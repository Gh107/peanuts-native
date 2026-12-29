# rt-multiplayer

Peanuts Multiplayer runtime logic: shared helpers, Peanuts Online, and Peanuts Local.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_multiplayer.h` (cbindgen, checked by `tests/header.rs`) |
| Modules | `shared/` (UTF-8 BMP name sanitization), `online/` (TLS SPKI pin trust policy, friends list, presence state, JNI bridge), `local/` (`auth.rs` room code and HMAC link auth, `disc.rs` DNS-SD LAN discovery, `ldn.rs` LDN rules, `mpnet.rs` transport framing and rate limits, `room.rs` room state formatting and host-list parsing) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-multiplayer --locked
```

## Credits

Designed and built by @davdxpx.
