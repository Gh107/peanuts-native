# rt-rendergraph

The render graph for the Vulkan replay: it plans each submission's passes from the command records (which targets a pass draws, where it must end, which clears fold into its begin), tracks the barriers at each pass end, and compares its plan with the passes the replay actually made. Rules it plans are applied one by one behind a switch.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_rendergraph.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the pass decisions inside `engine/gfx/vk_android/vka_draw.c` and `vka_exec.c`, rule by rule |
| Switches | `DM_VK_RG_SHADOW` (plan beside the replay and compare), `DM_VK_RG_RULES` (apply rules; `2` folds clears, L2) |
| More | [validation/renderer-phase0.md](../../peanuts-docs/development/core/validation/renderer-phase0.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-rendergraph --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. g0giberry started this crate (the graph and its pass-end barrier tracker) and closed its first gaps (the flush wait and texel buffers); davdxpx carried it on to the planner, the shadow comparison and the rules. The replay's pass logic it plans against came with Banana Native (by moceure, built on seedds' nxnative) and was extended by igawa6, g0giberry and others.
