# rt-memory

Guest memory and resource lifetime for the Vulkan replay: the placed guest segments and the holes in them, images and views reached only through generation-checked handles and destroyed after the last submission that used them, and the memory strategy (placed maps, exported alias, AHardwareBuffer alias, shadow buffers) from the startup probes.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_memory.h` (cbindgen) |
| Takes the place of | the lifetime rules of the texture cache in `engine/gfx/vk_android/vka_tex.c`, the guest range lookup of `vka_mem.c` (`lookup` asks the guest map, `pn_mem_gs_lookup`; the segment table and its edits stay in C), and the table of windows over a virtual pool of `vka_mem.c` (`vwin.rs`: which window, sparse binds or mirror copies; `rt-vk-backend` `memory/windows.rs` makes the buffers and records the binds and copies), and raw global memory's table with its hints and sink, `vka_gmem.h` (`gmem_table.rs`), and `engine/host/hle_fdstat.c`, and the code plans of `engine/host/loader.c` (`code_plan.rs`, `aspect_plan.rs`: `fpslocker_plan.h`, `aspect_plan.h` and `option_patch.h`; the pages, their permissions and the log stay in C), and the live pools (`live_pools.rs`) and flushed ranges (`flushed.rs`) that `rt-nvn` `host/pools.rs` keeps, and the virtual pools with their page tables `rt-nvn` `host/virtual_pools.rs` maps in (`virtual_pools.rs`), and the dirty-page tracker, all of `engine/gfx/nvn/nvn_dirty.c` (`dirty/`; `dirty/host.rs` has its switches and hooks, in a host only), and of `vka_mem.c` the list of give-backs under way (`pending_givebacks.rs`), the placement diagnostics (`place_diag.rs`) and the pieces of file-backed pools (`file_pieces.rs`; the system calls stay in `vka_fileback.h`), and the tile blocks and tile layout of `engine/gfx/vk_android/vka_sparse.c` (`sparse_tiles.rs`; the binds and the queue stay in C) |
| Switches | `DM_VK_MEM_SHADOW` (follow the C cache and count differences), `DM_VK_MEM_LIFETIME` (decide; on by default), `DM_VK_VMIRROR` (mirror windows where no sparse window can be made; tri-state `-1`/`0`/`1`, auto resolves to off by default), `DM_FD_LOG` (`fd_log.rs`) |
| More | [validation/runtime-parts.md](../../peanuts-docs/development/core/validation/runtime-parts.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-memory --locked
python3 -m unittest tests/test_guest_layout_old_c.py   # the guest block's alias region, likewise
python3 -m unittest tests/test_code_plans_old_c.py   # the code plans against the C they were
python3 -m unittest tests/test_sparse_tiles_old_c.py   # the tiles of sparse images, likewise
python3 -m unittest tests/test_sa_hook_old_c.py     # the takeover of StandardAllocator::Allocate, likewise
python3 -m unittest tests/test_gmem_log_old_c.py     # the raw global memory write log's reader against the C it was
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

The table of file-backed pieces (`file_pieces.rs`) is from [Anka Native](https://github.com/EddizEge/AnkaNative) by EddizEge (MIT, [app/NOTICE.md](../../app/NOTICE.md)).
