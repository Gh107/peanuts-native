# rt-rendergraph

The render graph for the Vulkan replay: it plans each submission's passes from the command records (which targets a pass draws, where it must end, which clears fold into its begin), tracks the barriers at each pass end, and compares its plan with the passes the replay actually made. Rules it plans are applied one by one behind a switch.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_rendergraph.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the pass decisions inside `engine/gfx/vk_android/vka_draw.c` and `vka_exec.c`, rule by rule; the depth-image rule of `mesh_prepass_cut` (`prepass.rs`) |
| Switches | `DM_VK_RG_SHADOW` (plan beside the replay and compare), `DM_VK_RG_RULES` (apply rules; `2` folds clears, L2; `1024` stores unwritten depth and stencil NONE, L7; `2048` lets B3 answer before render conditions resolve; `8192` lets B3 take buffer reads before the pixel shader as quiet; `131072` scopes B3 to draws on the pass begin's targets, included in the default `-1`, `225152` / `0x36f80`; `262144` opt-in clear-only barrier transparency across disjoint `clear_rect` passes, off in default `-1`, pass `487296` / `0x76f80` to enable alongside the default; `524288` opt-in: a game barrier leaves queued clears waiting for their pass, off in default `-1`, pass `749440` / `0xb6f80` to enable alongside the default); `DM_VK_CHUNK_FIRST` (the size of a submission's parts, `pn_rg_part_draws`, which the replay and the plan both split by; default `0` off); `DM_VK_TF_PASS` (transform feedback captures share a pass, `tf_carry.rs`; `2` also checks the order; default `1`; `0` off) |
| More | [validation/renderer-phase0.md](../../peanuts-docs/development/core/validation/renderer-phase0.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-rendergraph --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
