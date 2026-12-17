# nvn-ir-gen

Reads `engine/gfx/nvn/ir/ops.toml`, the schema of the NVN command records, and writes both sides from it: the C header `engine/gfx/nvn/ir/nvn_ir_gen.h` and the Rust types of [rt-ir](../rt-ir/README.md). Every payload's layout is computed with the C rules of the AArch64 ABI and written as asserts on both sides, so a compiler that disagrees stops the build.

| | |
|---|---|
| Layer | `tool` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib and a binary (the generator) |
| C header | writes `engine/gfx/nvn/ir/nvn_ir_gen.h` |
| Takes the place of | hand-kept record structs in C |
| More | [command-ir.md](../../peanuts-docs/development/core/command-ir.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p nvn-ir-gen --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time.
