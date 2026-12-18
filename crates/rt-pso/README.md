# rt-pso

Pipelines and shaders for the Vulkan replay. Today: the SPIR-V rewrites the replay makes when it creates a shader module, each byte for byte as the C one, so the replay can make both, compare them and then take the Rust one. They live here and not in [spv-passes](../spv-passes/README.md): a change there moves every game's shader library, a change here does not.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_pso.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the rewrites of `engine/gfx/vk_android/vka_spvpatch.c`, one at a time; the pool feedback's early/late twin table of `vka_shader.c` |
| Switches | `DM_VK_SPV_RT` (0 the C rewrites, 1 both and compared, 2 the Rust ones); `DM_VK_POOL_RELAY` (1: a vertex stage's pool reads relayed through the pixel stage on a device without vertex-pipeline stores); `DM_VK_ALPHA_FREEZE` (0: the alpha test's function stays a specialization constant; default 1: folded into the pixel module per pipeline, relay cache); `DM_VK_SPEC_FOLD` (1: every stage's specialization folded in; default 0); `DM_VK_POS_INVARIANT` (1: position outputs decorated `Invariant` in every module the hook makes; default 0); `DM_VK_PRECISE_POS` (1: vertex-pipeline float arithmetic NoContraction in every module the hook makes; default 0) |
| More | [SHADERS.md](../../peanuts-docs/development/android/SHADERS.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-pso --locked
python3 -m unittest tests/test_pso_parity.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
