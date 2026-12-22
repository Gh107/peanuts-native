# rt-vk-backend

The Vulkan output of the replay, part by part as it leaves `engine/gfx/vk_android/vka_draw.c`. Today it holds the draw path's diagnostics (`diag`): what the `DM_VK_*` switches for finding a wrong draw log, what they count, and the state only they use. The replay still records every Vulkan command itself; it asks once per submission which diagnostics are on and calls nothing here for a draw, a descriptor or a pass while none is.

| | |
|---|---|
| Layer | `backend` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_vk_backend.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the diagnostics in `engine/gfx/vk_android/vka_draw.c` |
| Switches | `DM_VK_SB_PEEK`, `DM_VK_UB_PEEK`, `DM_VK_SB_WATCH`, `DM_VK_PEEK_DUMP`, `DM_VK_GMEM_REACH` (`diag/peek.rs`), `DM_VK_TEX_PEEK`, `DM_VK_TEX_STATS_TABLE` (`diag/textures.rs`), `DM_VK_RANGE_WATCH` (`diag/watch.rs`), `DM_VK_SHADER_STATS`, `DM_VK_BISECT`, the draw lines of `DM_VK_RT_LOG` and `DM_VK_ZLOG` (`diag/draws.rs`), `DM_VK_DISP_OBJ` and the dispatch census (`diag/dispatch.rs`). `DM_VK_SKIP_FS` (`diag/draws.rs`) is a player's option as well: Hidden layers off (the Speedhack) sets it to the profile's `skip_layers`, so its check takes no lock |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-vk-backend --locked
```

`tests/c_lines/lines.txt` holds the lines the C functions printed for the inputs of `src/diag/reference.rs`; the Rust code has to print the same. `python3 crates/rt-vk-backend/tests/c_lines/generate.py --check` makes them again from the C of the commit before the move (Linux, gcc or clang). Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
