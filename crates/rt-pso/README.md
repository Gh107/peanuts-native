# rt-pso

Vulkan replay uses Rust directly for capability and subgroup queries, fragment output masks, specialization freezing and dual-source blending. Rust also handles vertex input conversion, precise depth and texture pool feedback. These runtime operations do not change the build-time shader chain.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_pso.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the rewrites of `engine/gfx/vk_android/vka_spvpatch.c`, one at a time; the pool feedback's early/late twin table of `vka_shader.c`; `engine/gfx/nvn/nvn_progkeys.h` (a program's stage keys by its serial) |
| Switches | `DM_VK_POOL_RELAY` (1: a vertex stage's pool reads relayed through the pixel stage on a device without vertex-pipeline stores); `DM_VK_ALPHA_FREEZE` (0: the alpha test's function stays a specialization constant; default 1: folded into the pixel module per pipeline, relay cache); `DM_VK_SPEC_FOLD` (1: every stage's specialization folded in; default 0); `DM_VK_POS_INVARIANT` (1: position outputs decorated `Invariant` in every module the hook makes; default 0) |
| More | [SHADERS.md](../../peanuts-docs/development/android/SHADERS.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-pso --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

## SPIR-V operands

The address rewrite uses the checked-in Rust operand table. Regenerate it from
Khronos SPIRV-Headers with the command below from the repository root. Omit
`--check` to write the table. The generator uses only a dev dependency.

```sh
cargo run --locked --manifest-path crates/Cargo.toml -p rt-pso --example spv_operands -- <path-to-spirv.core.grammar.json> --check
```
