# rt-nvn

The NVN front end: every function of NVN that a game gets, and what the game's NVN objects are to the host. It knows no Vulkan and never depends on [rt-vk-backend](../rt-vk-backend/README.md): the front end leaves records ([rt-ir](../rt-ir/README.md)), and the output reads them. It holds:

- `nvnBootstrapLoader`, which is all of NVN that a game imports, and the names it gives functions for (`slots`, `host`);
- what the calls do that reach the replay (`gpb_*`) or the rest of the host: memory pools, textures, programs, syncs, submissions, presents and the readings of a frame (`host`, one file each). Only a host holds that part: the Android one, and with the feature `c-host` the desktop replay and the comparison with the old C;
- what a command buffer records (`record`) and the state objects;
- command memory: the segments a recording goes through and what the host lends when the game's runs out (`cmd_memory`), the rooms for grants from an empty pool (`cmd_rooms`), and what recording takes, for the log (`cmd_stats`);
- which uses of a shader-code pool the GPU needs its memory for (`shader_pools`), and the census of the memory pools for the log (`memory_pools`);
- the descriptor pools' ranges in the host's texture and sampler tables (`desc_pools`);
- what a frame took, for the log (`frame_stats`);
- where a record holds an address or a pointer, for frame captures, and the capture's file (`capture`);
- what `nvnDeviceGetInteger` answers, for both consoles (`device_info`);
- the textures the CPU fills in place, until a flush of their memory says so (`flushed_textures`);
- a stage's shader key, the keys kept by a program's serial, and the copy of a program a bind names (`programs`);
- what a queue's stages are bound to, and which bindings a finalize drops (`bindings`).

The tables have locks of their own, except `cmd_rooms`, which are each thread's; the shader-code pools are looked up without one. The two NVN generations share all of it; what sets them apart (the device items and versions, how a shader control section is read) is described in `src/generation`, one file each, and comes in as values. What an NVN object looks like in the game's memory is described once, in [rt-ir](../rt-ir/README.md) (`objects`).

| | |
|---|---|
| Layer | `backend` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_nvn.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | all the C of `engine/gfx/nvn` but `nvn_entry.S`, now in [`archive/c-reference`](../../archive/README.md), and the headers `nvn_cmdarena.h`, `nvn_dpool.h`, `nvn_progkeys.h`, `nvn_progsnap.h` and `nvn_shpcache.h` |
| Switches | `DM_NVN_TEXPOOL_RANGE` (`desc_pools.rs`), `DM_VK_PLACE_SHADER_POOLS`, `DM_VK_SHPOOL_LOG` (`shader_pools.rs`), `DM_NVN_POOLS` (`memory_pools.rs`), `DM_NVN_API` (over `device_info.rs`), `DM_NVN_CMDSTAT` (`cmd_stats.rs`), `DM_NVN_CBLOG` (`cmd_memory.rs`), `DM_NVN_TSV`, `DM_NVN_TSV_CALLS`, `DM_NVN_FRAMES`, `DM_SLOWFRAME`, `DM_LONGFRAME`, `DM_NVN_PROF` (`frame_stats.rs`), read through `rt-config` `nvn.rs` |
| More | [nvn-objects.md](../../peanuts-docs/reference/nvn-objects.md), [command-ir.md](../../peanuts-docs/development/core/command-ir.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-nvn --locked
```

`tests/old_c` holds the crate to the C it was ported from: one folder per part (`programs`, `desc_pools`, `memory_pools`, `virtual_pools`, `cmd_memory`, `record`, `tex_layout`, `write_texels`, `textures`, `sync`, `flushed_textures`, `present`, `dirty`, `capture`, `device_info`) with the game's calls and the check sums of what the old C answered, called and logged. `python3 crates/rt-nvn/tests/old_c/generate.py --check` makes them again from the old C, and `--new` with the crate's static library, built with the feature `old-c`, from the crate (`tests/test_nvn_old_c.py` builds and runs that one on Linux).

`tests/old_c/times.py` with that library of a release build measures what recording a command costs, in ns, in the old C and today; its help says how to do that on a phone.

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
