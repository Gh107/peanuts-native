# rt-pso

Pipelines and shaders for the Vulkan replay. Today: the SPIR-V rewrites the replay makes when it creates a shader module, each byte for byte as the C one, so the replay can make both, compare them and then take the Rust one. They live here and not in [spv-passes](../spv-passes/README.md): a change there moves every game's shader library, a change here does not.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_pso.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the rewrites of `engine/gfx/vk_android/vka_spvpatch.c`, one at a time |
| Switches | `DM_VK_SPV_RT` (0 the C rewrites, 1 both and compared, 2 the Rust ones) |
| More | [SHADERS.md](../../peanuts-docs/development/android/SHADERS.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-pso --locked
python3 -m unittest tests/test_pso_parity.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. `precise_depth` is based on igawa6's original C implementation in `vka_spvpatch.c`; the other rewrites came with Banana Native (by moceure, built on seedds' nxnative) or were added in Peanuts Native.
