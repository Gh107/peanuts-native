# rt-vk-backend

The Vulkan output of the replay, part by part as it leaves C. It holds:

- the NVN state a queue keeps and the state records that change it (`state`), read and written in place in the replay's `vka_dstate`;
- a draw's pipeline key (`key`), its vertex input and vertex buffers (`vertex`), its dynamic state (`dynamic`) and its index buffer (`index`), from that state, the open pass and what the replay hands over once per draw (`facts`). A draw makes two calls for them, an indexed one three: `pn_vkb_key` makes the key and describes the vertex input, `pn_vkb_dyn_draw` takes the vertex buffers and the dynamic state and answers which of them the command buffer does not hold yet, `pn_vkb_index_draw` does so for the index buffer. Where a guest address is for the GPU only the replay knows: it is asked for a stream (`PnVkbVertexHost::place`) when its address, its size or the maps changed, and hands over what it found for the index buffer;
- the textures' Vulkan objects (`texture`): what the device can do with a format and what an NVN format is on it, the texture and sampler pools as descriptor tables with the IDs shaders read through them, the samplers of a pool's slots and of a draw, buffer textures as texel buffer views and as images copied on the GPU, what a new image holds at first (its storage or zeros), what the game reads back from a texture, the view formats learned for new images, and two compute passes: BCn encoded as ASTC and levels packed into block-linear storage. What to make and what is kept of it `rt-texture` decides; the replay hands over the device once;
- the draw path's diagnostics (`diag`): what the `DM_VK_*` switches for finding a wrong draw log, what they count, and the state only they use. The replay asks once per submission which are on and calls none of them for a draw, a descriptor or a pass while none is;
- what the CPU does for a submission until its fence (`effects`), and the frame's tail (`tail`): where the game may go on before the GPU is done. The rules are `rt-scheduler`'s, the ranges `rt-memory`'s;
- the queue of timeline values the host signals where the GPU's own signals are slow (`tlsig`): the ring in queue order and the check that a timeline's values only grow;
- LSFG 4 between two game frames (`framegen`): the programs of the player's own `Lossless.dll` as pipelines, the images and descriptors of the plan `rt-framegen` makes, the passes recorded with the barriers it asks for, and their GPU times;
- the shader modules (`pipeline`): the module functions of the replay's table (`driver.rs`: pool reads reported, early kills made demotes, 64-bit addresses lowered) and each shader's modules, made once per recipe of `rt-pso` (`modules.rs`);
- the pipeline layouts (`pipeline/layouts.rs`), one per different set 0, found by a draw's shaders without a lock;
- the driver's pipeline cache (`pipeline/cache.rs`): its file, the stamp beside it, and the saves on a thread of their own;
- the way into the driver's shader compiler (`pipeline/compile.rs`): the crash guard's record around each call, one call at a time where the driver needs it;
- the gate of the background compiles and the list of the pipelines being made (`pipeline/gate.rs`);
- the pipelines themselves (`pipeline/make.rs`), the only place that has the driver make one of a game's shaders (into the parts' own caches through the replay's `parts_create`): described from the draw's key (`pipeline/describe.rs`), taken from the driver's cache, linked from parts (`pipeline/parts.rs`) or made whole;
- the pipeline of each draw and dispatch (`pipeline/table.rs`), found without a lock, made on the frame path or, while its draws are skipped, by the background threads (`pipeline/workers.rs`), which also make the linked ones' optimized twins;
- what is made ahead of the draws: the lists of earlier runs (`pipeline/prewarm.rs`), the library's compute shaders (`pipeline/compute_warm.rs`), and the game's start that waits for some of it (`pipeline/startup.rs`).

Outside `texture` and `framegen` the replay still records every Vulkan command itself.

## How a draw's facts travel

There is one `PnVkbFacts` (`facts.rs`), the replay's `DF`. Every part of a draw reads it, nothing copies it, and no field is cleared between draws: a field that only some draws have says which flag it goes with.

| Filled | By | What |
|---|---|---|
| once per submission | `facts_begin` (`vka_draw_sub_begin`) | where the open pass, its drawn rectangle, the switches, the driver's defaults and the vertex input's device part are, and the callback for a pixel shader's modules. `g_draw_caps` holds the flags of the device and the submission, the start of each draw's `flags` |
| once per draw, before `pn_vkb_key` | `draw_body` | the state, the vertex and the pixel shader (pointers), the draw's flags, its topology and its indices |
| once per draw, before `pn_vkb_dyn_draw` | `draw_body` | what is known only after the pipeline and the descriptors: the state of the address maps, the pass's own attachments it samples, the query it begins, the scissor and the scale, and the flags of these |

What the replay already holds is read where it is: the queue's state (`vka_dstate`), the pass (`R`), a shader (`vka_shader`, its library entry). `vka_draw.c` asserts that the layouts agree. What Rust derives goes into state it keeps (`PnVkbVertex`, `PnVkbIndex`, `PnVkbDyn`), with what it was made from, and the replay makes the Vulkan calls from there.

A new part of a draw reads these fields. If it needs a fact that is not there, the fact becomes a field, written at the one place where the replay learns it, or a pointer when the replay keeps it anyway. A value only a rare case needs is not written for every draw: it is read through the pointer, or asked for by a callback.

| | |
|---|---|
| Layer | `backend` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_vk_backend.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the state records, the pipeline key, the vertex input, the vertex and index buffers, the dynamic state and the diagnostics in `engine/gfx/vk_android/vka_draw.c`; `vka_tbuf.c`, the formats, the making of images, their uploads and what they take from an earlier one, how long they live and what the pool's slots hold after them, their limit, what goes under it and the statistics, the learned view formats, the pool's tables, the samplers, `ReadTexels` and the block-linear write-back's pass in `vka_tex.c`, and the ASTC encoder of `vka_bcn_fallback.c`; the module hook, the variants and what the preparing step holds on to in `vka_shader.c`; the layouts, the pipeline cache's file, the background compiles' gate, the making of pipelines, their table, the asynchronous threads, the prewarm and the compute warm-up in `vka_pso.c`, `vka_pwquiesce.h`; `DM_VK_TS_LOG`'s, the carried effects and the render conditions' report table in `vka_exec.c`; `vka_poolslot.h`, `vka_tlsig.h` |
| Switches | `DM_NVN_TAIL_RELEASE` (`tail.rs`), `DM_VK_TBUF` (`texture/buffers.rs`), `DM_VK_SAMP_LOG` (`texture/samplers.rs`), `DM_VK_VIEW_LEARN` (`texture/view_formats.rs`), `DM_VK_UBWC`, `DM_VK_UBWC_RAWVIEW`, `DM_VK_ZSHARE`, `DM_VK_ZSHARE_MAX_MB`, `DM_VK_IMG_FAMILY`, `DM_VK_SPARSE_RES`, `DM_VK_BIGIMG_MB` (`texture/images.rs`), `DM_VK_UPLOAD_MT`, `DM_VK_UPLOAD_MT_MIN`, `DM_VK_UPLOAD_MT_BCN`, `DM_VK_NANSCAN_DUMP` (`texture/upload`), `DM_VK_POOL_FB`, `DM_VK_SAMP_SLOTS` (`texture/pool.rs`), `DM_VK_IMG_LIMIT_MB`, `DM_VK_IMG_RESERVE_MB`, `DM_VK_IMG_PSI`, `DM_VK_IMG_GPU_ONCE`, `DM_VK_IMG_DEAD`, `DM_VK_PRUNE_MS` (`texture/limit.rs`), `DM_VK_PUSH_DESC` (`pipeline/layouts.rs`), `DM_VK_PCACHE`, `DM_VK_PCACHE_KEEP`, `DM_VK_PCACHE_SAVE_S`, `DM_VK_PCACHE_SAVE_BIG_S` (`pipeline/cache.rs`), `DM_VK_PSO_SLOTS` (`pipeline/gate.rs`), `DM_VK_DEPTH_ONLY_BLEND` (`pipeline/describe.rs`), `DM_VK_PSO_LINK_NOW` (`pipeline/make.rs`), `DM_VK_PSO_ASYNC`, `DM_VK_CS_LANE`, `DM_VK_GPL_OPT` (`pipeline/workers.rs`), `DM_VK_CS_ASYNC`, `DM_VK_CS_ASYNC_RETYPE`, `DM_VK_SKIP_NDVE` (`pipeline/table.rs`), `DM_VK_PREWARM`, `DM_VK_PREWARM_MAX`, `DM_VK_PREWARM_MEM_MB`, `PN_SHADERWATCH` (`pipeline/prewarm.rs`), `DM_VK_CS_WARM` (`pipeline/compute_warm.rs`), `DM_VK_GPL_PROBE`, `DM_VK_GPL_GIVEUP` (`pipeline/parts.rs`), `DM_VK_VATTR_CLEAR` (`state.rs`), `DM_VK_BLEND_COPY` (`key.rs`), `DM_VK_VIN_SKIP`, `DM_VK_VB_FILTER` (`vertex.rs`; the second also `index.rs`), `DM_VK_DYN_FILTER`, `DM_VK_DS_PASS`, `DM_VK_DEPTH_OFF_OP`, `DM_VK_DEPTH_EQ_RELAX` (`dynamic.rs`), `DM_VK_SB_PEEK`, `DM_VK_UB_PEEK`, `DM_VK_SB_WATCH`, `DM_VK_PEEK_DUMP`, `DM_VK_GMEM_REACH` (`diag/peek.rs`), `DM_VK_TEX_PEEK`, `DM_VK_TEX_STATS_TABLE` (`diag/textures.rs`), `DM_VK_RANGE_WATCH` (`diag/watch.rs`), `DM_VK_SHADER_STATS`, `DM_VK_BISECT`, the draw lines of `DM_VK_RT_LOG` and `DM_VK_ZLOG` (`diag/draws.rs`), `DM_VK_DISP_OBJ` and the dispatch census (`diag/dispatch.rs`), `DM_NVN_OVERLAP_STATS` (`diag/overlap.rs`, `diag/tail.rs`), the lines of `DM_VK_UB_STATS`, `DM_VK_TS_LOG` and `DM_VK_PROF` and the steps of `DM_VK_GPUPROF` (`diag/replay.rs`). `DM_VK_SKIP_FS` (`diag/draws.rs`) is a player's option as well: Hidden layers off (the Speedhack) sets it to the profile's `skip_layers`, so its check takes no lock |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-vk-backend --locked
```

`tests/c_lines/lines.txt` holds the lines the C functions printed for the inputs of `src/diag/reference.rs`; the Rust code has to print the same. `python3 crates/rt-vk-backend/tests/c_lines/generate.py --check` makes them again from the C of the commit before the move (Linux, gcc or clang).

`tests/c_state/sums.txt` holds check sums of what the C made of 200,000 state records and 500,000 draws, 200,000 of them with vertex streams and indices in, across and outside placed memory that moves: every field of the state, the bytes of each key, each Vulkan call with its values and in its order, each lookup of a guest address, and each log line. `tests/c_state.rs` repeats the inputs and has to make the same sums. `python3 crates/rt-vk-backend/tests/c_state/generate.py --check` makes them again from the C before the move, and `--new target/debug/librt_host.a` from today's `vka_draw.c` with the Rust it calls (`tests/test_vk_backend_c_state.py` runs that one on Linux).

`tests/c_texture/sums.txt` holds check sums of what the C made of 360,000 calls to the samplers and the buffer textures, 45,000 questions about formats, 180,000 first uses, 90,000 compute passes, 45,000 calls to the learned view formats, 180,000 steps of a texture pool with 500 devices' tables, 22,500 reads of texels, 90,000 images made, 78,000 uploads with what they copy and 80,000 images given another `VkImage`, on four devices: every Vulkan call with its values and in its order, every answer and each log line. `python3 crates/rt-vk-backend/tests/c_texture/generate.py --check librt_host.a` makes them again from the C before the move and the Rust of its day, `--new target/debug/librt_host.a` from the Rust and what is left of the C (`tests/test_vk_backend_c_state.py` runs that one on Linux), and `--time` measures what every draw asks for.

`tests/c_lifetime/sums.txt` holds check sums of what the C did over 144,000 steps in the lives of textures' images: shared, held, evicted, given another `VkImage`, kept past their texture object, gone with their pool, and evicted under a limit that follows the system's and the device's memory: each object destroyed, when and in which order, every line logged, and the cache's state after each step. Its `generate.py` takes the same options with today's `librt_host.a`, and `--slots` has the replay's own code write the texture pool's slots through the same steps: none may name a view that is gone when a submission begins, also while the device has no memory for zeros in its place, but for the slots that need them (`tests/test_vk_backend_c_state.py` runs both on Linux).

`tests/modules.rs` has six threads ask for the same modules at once: one of each survives, every other one is destroyed once. What each module holds is `crates/rt-pso/tests/c_shader`.

`tests/c_pipeline/sums.txt` holds check sums of what the whole `vka_pso.c` did over `vka_shader.c` and the libraries of that harness, on 690 devices and sets of switches, each played again over the files of the run before, some damaged, of another driver or with another shader library, some with what the runs before made and used made ahead, the last ones linked from parts (`VK_EXT_graphics_pipeline_library`) and on the asynchronous threads, over a driver that ends the process on some shaders, which the runs after leave out, then the same shaders again with one thing of the state changed, then compiles that take time and shaders the driver ends the process on only once, and at the end the game's start that waits for what is made ahead, beside the compute warm-up and with little memory: every layout and pipeline with all it is made from, every answer, log line and file, in order. Its `generate.py` takes the same options (`tests/test_vk_backend_c_pipeline.py` runs `--new` on Linux). The threads run one after another, where the main one waits for them: what several do at once has no one order to compare. `generate.py --at-once` lets all of them run and checks that no pipeline is left unmade.

`tests/cache.rs` has four threads ask for saves of the pipeline cache while it grows: one save at a time, every file whole.

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.
