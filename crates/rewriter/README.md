# rewriter

Rewrites a game's ARM64 modules (NSO, NRO) so they run natively: `svc`, the thread registers, `x18`, exclusive windows, jump tables, spin-waits, the SDK gates and the patches a game's profile names, in parallel over the module.

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | none (the phone reaches it through [android-pack-jni](../android-pack-jni/README.md)) |
| Takes the place of | `packer/patch_nso.py` and `packer/rwspin_native/rwspin.c` |
| More | [build-engine.md](../../peanuts-docs/development/core/build-engine.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rewriter --locked
cargo test --manifest-path crates/Cargo.toml -p golden --locked --test golden_equivalence
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

Based on igawa6's original C implementation of the spin-wait rewrite (`rwspin.c`).
