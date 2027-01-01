# rt-pso

The mesh replay converts task and mesh SPIR-V in [memu](src/memu/mod.rs).
The [vertex shader](src/memu_vs.rs) reads the arena using the same layout.
[Pixel inputs and direct payload checks](src/memu_spv.rs) keep the fallback
to a workgroup copy for payloads that cannot be read directly. The C reference
in `tests/old_c/old_memu_spv.c` covers the Switch 2 clip and primitive ID changes.

Vulkan replay uses Rust directly for capability and subgroup queries, fragment output masks, specialization freezing and dual-source blending. Rust also handles vertex input conversion, precise depth and texture pool feedback. These runtime operations do not change the build-time shader chain.

Every module of a game's shader has its words from one chain (`src/module`): the library's words, what the entry's binding records call for, what the device and driver need, then the variant a pipeline asks for, named by one recipe. The device, the switches and the profile are handed over once.

The libraries a run plays (`src/played.rs`: this version's, another one this host reads the same, those of the mods) are chosen once and stay open; a shader this device cannot run is refused there, one with dynamic texture handles unless `src/dyn_handles.rs` proves where they come from.

What the next start makes ahead (`src/prewarm`): the list of the pipelines a game's runs made (`list.rs`, its records and the pipeline key they hold in `record.rs`) and, with Smoother next start on, those they used, transform feedback captures among them (`used.rs`).

What a graphics pipeline is made from, as far as it is a decision (`src/description.rs`): the outputs retyped for integer targets, the targets of a pipeline without colour writes, the dynamic states, and by what the parts a pipeline is linked from are told apart. Every pipeline a run asked for is in one table (`src/pipeline_table.rs`), and those draws wait for are made in the order of `src/pipeline_queue.rs`: the cheapest first, the oldest in its turn.

What a driver's compiler cannot take is remembered here: the pipelines and programs a run ended in (`compile_guard.rs`, `prep_guard.rs`), the shaders whose compile takes long (`heavy.rs`), the pipelines being made now (`builds.rs`) and, for a driver that must not have two threads in its compiler, whose turn it is (`turn.rs`). For one that crashes there, a crash ends the one call and not the game (`contain.rs`).

What set 0 of a pipeline layout holds comes from its shaders' records (`src/set_layout.rs`). `src/grown.rs` is the map for what draws look up: it only grows and is read without a lock.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_pso.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the rewrites of `engine/gfx/vk_android/vka_spvpatch.c`, one at a time; how `vka_shader.c` put them together (`src/module`), chose the shader libraries and refused what the device cannot run (`played.rs`); `vka_dynsrc.h` (`dyn_handles.rs`); the prewarm list of `vka_pso.c`, `vka_pwlist.h`, `peanuts_swhot.h` and `peanuts_swtf.h` (`prewarm`); the pool feedback's early/late twin table of `vka_shader.c`; the image formats a module declares (`img_decl.rs`); the module scan of `vka_resscale.h` (`res_scale.rs`); the Vulkan binding walker, handle-table pool records, driver constant segments and support buffer fill of `vka_bind.c` (`bind_walk.rs`) |
| Switches | `DM_VK_POOL_RELAY` (1: a vertex stage's pool reads relayed through the pixel stage on a device without vertex-pipeline stores); `DM_VK_ALPHA_FREEZE` (0: the alpha test's function stays a specialization constant; default 1: folded into the pixel module per pipeline, relay cache); `DM_VK_SPEC_FOLD` (1: every stage's specialization folded in; default 0); `DM_VK_POS_INVARIANT` (1: position outputs decorated `Invariant` in every module the hook makes; default 0). `DM_VK_SHLIB`, `DM_VK_SHLIB_MODS`, `DM_VK_TEX_DYN` (`played.rs`); `DM_VK_PREWARM_SEED`, `DM_VK_PREWARM_KEEP`, `DM_VK_PREWARM_WHY`, `PN_SHADERWATCH` (`prewarm`); `DM_VK_PSO_PREP_GUARD`, `DM_VK_PSO_PREP_STUCK_S` (`compile_guard.rs`, `prep_guard.rs`). In `src/module`: `DM_VK_SUBGROUP_PIN`, `DM_VK_SUBGROUP_GS`, `DM_VK_SHUFFLE_LDS` (`subgroups.rs`), `DM_VK_ONE_LANE`, `DM_VK_ONE_LANE_BASE`, `DM_VK_QUAD_DERIV`, `DM_VK_QUAD_SHFL`, `DM_VK_GUARDED_LOG2`, `DM_VK_PRECISE_POS`, `DM_VK_GS_FILL`, `DM_VK_GMEM_BYPASS` (`chain.rs`), `DM_VK_TABLE_POOL` (`tables.rs`), `DM_VK_CS_IMG_UBO` (`images.rs`) |
| More | [SHADERS.md](../../peanuts-docs/development/android/SHADERS.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-pso --locked
```

`tests/c_shader/sums.txt` holds check sums of all that `vka_shader.c` did before its parts moved here, on 282 devices, sets of switches and pack folders: the words of every module, every answer and every log line, in order. The shader libraries are made of the repository's own test modules and of generated ones (`library.py`). `python3 crates/rt-pso/tests/c_shader/generate.py --check` makes the sums again from the old C with the old crates, and `--new target/debug/librt_host.a` (built with `--features rt-vk-backend/c-host`) from today's `vka_shader.c` and `rt-vk-backend`'s `replay_shaders.rs` with the Rust they call (`tests/test_pso_c_shader.py` runs that one on Linux). `--trace N` prints what happens in configuration N.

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
