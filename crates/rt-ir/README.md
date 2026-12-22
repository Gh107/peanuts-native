# rt-ir

The format the NVN front end and the Vulkan output share: a read-only view over the NVN command records that `engine/gfx/nvn/hle_nvn.c` writes into guest command memory: `{op, size}` records with typed payloads. The op numbers and payload types are generated from `engine/gfx/nvn/ir/ops.toml` by [nvn-ir-gen](../nvn-ir-gen/README.md); host pointers inside a payload stay opaque. `src/objects.rs` describes the NVN objects the host lays out in the game's memory; it is their only description, and `nvn_obj.h` takes the C types from the header made of it.

| | |
|---|---|
| Layer | `base` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_nvn_objects.h` for the objects (cbindgen, checked by `tests/header.rs`); the records' is `engine/gfx/nvn/ir/nvn_ir_gen.h`, from the same schema |
| Takes the place of | nothing yet: it is how Rust code reads the records the C replay reads |
| More | [command-ir.md](../../peanuts-docs/development/core/command-ir.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-ir --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
