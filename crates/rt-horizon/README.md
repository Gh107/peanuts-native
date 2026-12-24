# rt-horizon

What Horizon does for a game, part by part as it leaves `engine/host`: what its services answer, and the rules it has for a process. Guest memory itself is [rt-memory](../rt-memory/README.md)'s, threads and pace are [rt-scheduler](../rt-scheduler/README.md)'s.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_horizon.h` (cbindgen, checked by `tests/header.rs`) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-horizon --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
