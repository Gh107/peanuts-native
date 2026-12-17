# rt-ir

A read-only view over the NVN command records that `engine/gfx/nvn/hle_nvn.c` writes into guest command memory: `{op, size}` records with typed payloads. The op numbers and payload types are generated from `engine/gfx/nvn/ir/ops.toml` by [nvn-ir-gen](../nvn-ir-gen/README.md); host pointers inside a payload stay opaque.

| | |
|---|---|
| Layer | `base` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | none of its own (the C side of the same schema is `engine/gfx/nvn/ir/nvn_ir_gen.h`) |
| Takes the place of | nothing yet: it is how Rust code reads the records the C replay reads |
| More | [command-ir.md](../../peanuts-docs/development/core/command-ir.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-ir --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. The command records it describes are the ones the NVN layer has written since Banana Native (by moceure, built on seedds' nxnative).
