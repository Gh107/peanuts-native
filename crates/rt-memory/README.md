# rt-memory

Guest memory and resource lifetime for the Vulkan replay: the placed guest segments and the holes in them, images and views reached only through generation-checked handles and destroyed after the last submission that used them, the texture cache's limit and eviction order, and the memory strategy (placed maps, exported alias, AHardwareBuffer alias, shadow buffers) from the startup probes.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_memory.h` (cbindgen) |
| Takes the place of | the lifetime and eviction rules of the texture cache in `engine/gfx/vk_android/vka_tex.c` and its former `vka_texlimit.h`, and the guest range lookup of `vka_mem.c` (`lookup` asks the guest map, `pn_mem_gs_lookup`; the segment table and its edits stay in C), and the table of windows over a virtual pool of `vka_mem.c` (`vwin.rs`: which window, sparse binds or mirror copies; the buffers, binds and copies stay in C), and `engine/host/hle_fdstat.c`, and the live pools (`live_pools.rs`) and flushed ranges (`flushed.rs`) of `engine/gfx/nvn/nvn_pool.c`, and the virtual pools with their page tables of `engine/gfx/nvn/nvn_vpool.c` (`virtual_pools.rs`) |
| Switches | `DM_VK_MEM_SHADOW` (follow the C cache and count differences), `DM_VK_MEM_LIFETIME` (decide; on by default on Mali's system driver), `DM_VK_VMIRROR` (mirror windows where no sparse window can be made; tri-state `-1`/`0`/`1`, auto resolves to off by default), `DM_FD_LOG` (`fd_log.rs`) |
| More | [validation/runtime-parts.md](../../peanuts-docs/development/core/validation/runtime-parts.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-memory --locked
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

The texture cache's limit and pressure rules are based on igawa6's original C implementation in `vka_texlimit.h`.
