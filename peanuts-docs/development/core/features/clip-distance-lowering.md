# Capability-Gated `ClipDistance[0]` Lowering

## Summary

Some mobile Vulkan drivers (including certain ARM Mali and PowerVR builds) do not expose `VkPhysicalDeviceFeatures::shaderClipDistance`. When a Switch game executes a vertex shader declaring `OpCapability ClipDistance` and `BuiltIn ClipDistance`, submitting that module verbatim causes shader validation failures, pipeline creation failures, or native driver crashes.

Peanuts Native lowers `ClipDistance[0]` cleanly inside `crates/rt-pso` (`clip_dist.rs` and `relay_cache.rs`) strictly when `!V.clip_dist` is recorded at device initialization. Devices that advertise native `shaderClipDistance` never allocate a rewritten module, and modules without `OpCapability ClipDistance` or `BuiltIn ClipDistance` are left completely untouched.

This feature is authored by `davdxpx` (`f63df8b056`, `6ffa54b16d`, `a8a982a668`, `8b4dbc532c`, and merge `e1165e2cf0`).

## Device capability gating (`!V.clip_dist` bit 3)

During Vulkan device creation in `engine/gfx/vk_android/vka_dev.c`, the replay records `V.clip_dist` from `VkPhysicalDeviceFeatures::shaderClipDistance`. When `engine/gfx/vk_android/vka_shader.c` initializes the relay cache:

```c
pn_pso_relay_init(
    SHADER_CFG_GET(pool_relay, 0),
    vka_tex_pfb_flags(),
    V.props.limits.maxVertexOutputComponents,
    V.props.limits.maxFragmentInputComponents,
    relay_make,
    relay_drop,
    SHADER_CFG_GET(fold, 1) | (!V.clip_dist ? 8 : 0)
);
```

Inside [relay_cache.rs](../../../../crates/rt-pso/src/relay_cache.rs):

- `FOLD_ALPHA = 1` (bit 0): folds `dm_alpha_func` specialization constants (`DM_VK_ALPHA_FREEZE`).
- `FOLD_ALL = 2` (bit 1): folds all stage specialization constants (`DM_VK_SPEC_FOLD`).
- `POS_INVARIANT = 4` (bit 2): marks position outputs `Invariant` (`DM_VK_POS_INVARIANT`).
- `CLIP_DIST_LOWER = 8` (bit 3): enables `ClipDistance[0]` lowering when both create/destroy callbacks are supplied (`s.clip_lower = has_cb && (fold & CLIP_DIST_LOWER) != 0`).

Because `CLIP_DIST_LOWER` is derived purely from hardware feature support (`!V.clip_dist`), there is no GPU vendor string check in shared shader code. Any Vulkan device lacking `shaderClipDistance` gets the lowering automatically; any device supporting `shaderClipDistance` runs the original SPIR-V unchanged.

## Scan and detection (`clip_dist_scan`)

Before rewriting anything, `clip_dist_scan` in [clip_dist.rs](../../../../crates/rt-pso/src/clip_dist.rs) performs a fast single-pass scan over the SPIR-V word stream and returns a bitmask:

| Bit | Constant | Value | Meaning |
|---:|---|---:|---|
| 0 | `PN_PSO_CLIP_CAP` | `1 << 0` | Module declares `OpCapability ClipDistance` (capability ID `32`) |
| 1 | `PN_PSO_CLIP_STANDALONE` | `1 << 1` | Module has a standalone `Output` variable decorated `BuiltIn ClipDistance` (`3`) |
| 2 | `PN_PSO_CLIP_STRUCT_MEMBER` | `1 << 2` | Module has a `BuiltIn ClipDistance` member inside an `Output` interface struct (such as `gl_PerVertex`) |

Modules returning `0` exit immediately with zero heap allocations and zero rewritten words. The same scan is exported through `engine/include/pn_pso.h` as `pn_pso_clip_dist_scan`.

## Two supported vertex output layouts

```text
  Case A: Standalone Output (float or float[N])
  ---------------------------------------------
  Before: OpCapability ClipDistance
          OpDecorate %v BuiltIn ClipDistance
          %v = OpVariable %ptr_out_float_or_arr Output
  After:  (capability removed)
          OpDecorate %v Location <loc>
          %v = OpVariable %ptr_out_float_or_arr Output

  Case B: Trailing gl_PerVertex Struct Member
  ---------------------------------------------
  Before: OpCapability ClipDistance
          OpMemberDecorate %gl_PerVertex <m> BuiltIn ClipDistance
          (existing OpAccessChain writes into struct member <m>)
  After:  (capability and member decoration removed)
          %priv = OpVariable %ptr_priv_type Private     [backing storage]
          %clip_out = OpVariable %ptr_out_float Output [at Location <loc>]
          (entry point interface includes %clip_out)
          (before every OpReturn: load %priv[0], store into %clip_out)
```

### Case A: Standalone `Output` variable (`float` or `float[N]`)

When `ClipDistance` is declared as a standalone `Output` variable of scalar `float` or array `float[N]`:

1. `OpCapability ClipDistance` is stripped from the capability section.
2. `OpDecorate %var BuiltIn ClipDistance` is replaced with `OpDecorate %var Location <out_loc>`.
3. Existing loads, stores, and access chains against `%var` remain valid without duplicating instructions or introducing temporary variables.

### Case B: Trailing `gl_PerVertex` struct member

When `ClipDistance` is the trailing member of an `Output` interface block (typically `gl_PerVertex`):

1. `OpCapability ClipDistance` and the corresponding `OpMemberDecorate ... BuiltIn ClipDistance` are removed.
2. A `Private` storage-class backing variable is introduced so existing `OpAccessChain` / `OpInBoundsAccessChain` writes and reads targeting `ClipDistance` keep compiling cleanly without invalidating struct member indices or block layout.
3. Interface-only decorations that are forbidden on `Private` variables are stripped from the backing variable using `is_forbidden_private_deco`.
4. A new `Output float` variable `%clip_out` decorated with `Location <out_loc>` is added to the entry point interface list.
5. Before every `OpReturn` in the entry function, element `0` is read from the backing variable and stored into `%clip_out`.

### Paired fragment shader lowering (`lower_clip_dist_fragment`)

The vertex half exports the interpolated clip value at `<loc>`; the paired fragment shader consumes it:

1. Declares an `Input float` variable `%clip_in` decorated with `Location <in_loc>` and registers it in the fragment entry point's interface list.
2. Right after the entry block's leading `Function`-scope `OpVariable` instructions, emits a structured conditional discard:
   - `OpFOrdLessThan %bool %clip_in %const_0_0`
   - `OpSelectionMerge %merge None`
   - `OpBranchConditional %cond %kill_blk %merge`
   - `%kill_blk: OpKill`
   - `%merge: ...` (original fragment body continues unchanged)

If the interpolated distance is negative, the fragment is discarded via `OpKill`, matching single-plane `gl_ClipDistance[0]` culling semantics across GPUs without `shaderClipDistance`.

## Joint VS/FS free-location checker (`clip_dist_joint_free_loc`)

Choosing an arbitrary high `Location` risks colliding with either vertex outputs or fragment inputs, especially in shaders that use arrays or multi-slot matrices. `clip_dist_joint_free_loc(vs, fs, max_locations)` inspects **both** modules together before lowering:

- Collects all occupied output locations in the vertex shader (accounting for array lengths, matrices, and component spans).
- Collects all occupied input locations in the fragment shader.
- Computes the union of occupied slots across `[0, max_locations)` derived from `min(maxVertexOutputComponents, maxFragmentInputComponents) / 4`.
- Returns the lowest free `u32` location unused by both stages, or `None` if no slot fits within hardware limits (in which case lowering declines cleanly rather than emitting invalid SPIR-V).

In unit tests ([clip_dist.rs](../../../../crates/rt-pso/src/clip_dist.rs)):

- When VS occupies locations `0..2` and FS occupies `2`, the joint checker selects `Some(3)` (and returns `None` if `max_locations == 3`).
- Arrays and multi-slot structs are accounted for across their full span so `Some(7)` is picked when locations `0..7` are consumed (`None` when `max_locations == 7`).
- Runtime-sized arrays or exhausted location budgets return `None` safely.

## Khronos `spirv.h` decoration constant fix (`8b4dbc532c`)

During `spirv-val.exe` and audit verification, commit `8b4dbc532c` caught and fixed two critical Khronos `spirv.h` decoration constants in `crates/rt-pso`:

| Constant | Old (Wrong) | Khronos `spirv.h` (Correct) | Impact |
|---|---:|---:|---|
| `DEC_INVARIANT` | `23` | **`18`** | Used by `is_forbidden_private_deco` in `clip_dist.rs` (matching `pos_invariant.rs`) |
| `DEC_STREAM` | `38` | **`29`** | Used by `is_forbidden_private_deco` in `clip_dist.rs` to strip `Stream` decorations when cloning interface decorations onto `Private` backing variables |

Commit `8b4dbc532c` also hardened `relay_cache.rs` to refuse late-twin `pool_fb` errors rather than caching invalid rewritten modules.

### Full `is_forbidden_private_deco` filter

When moving a struct member's decorations onto a `Private` backing variable, `clip_dist.rs` strips all 15 interface-only SPIR-V decorations that trigger `spirv-val` errors on `StorageClass Private`:

- `DEC_RELAXED_PRECISION` (`0`)
- `DEC_BUILTIN` (`11`)
- `DEC_NOPERSPECTIVE` (`13`), `DEC_FLAT` (`14`), `DEC_PATCH` (`15`), `DEC_CENTROID` (`16`), `DEC_SAMPLE` (`17`)
- `DEC_INVARIANT` (`18`)
- `DEC_STREAM` (`29`)
- `DEC_LOCATION` (`30`), `DEC_COMPONENT` (`31`), `DEC_INDEX` (`32`)
- `DEC_OFFSET` (`35`), `DEC_XFB_BUFFER` (`36`), `DEC_XFB_STRIDE` (`37`)

## Relay-cache lifecycle and derived-module hardening (`a8a982a668`)

In [relay_cache.rs](../../../../crates/rt-pso/src/relay_cache.rs), commit `a8a982a668` bounded memory growth and hardened edge cases for paired module lowering:

1. **Bounded cache:** Caps kept module records and total word storage (initially `ALPHA_MAX_ENTRIES = 4096`, `ALPHA_MAX_WORDS = (32 << 20) / 4`; later raised to `8192` entries and `(64 << 20) / 4` words), refusing extra entries cleanly when exceeded so long play sessions cannot grow shader-word memory indefinitely.
2. **Paired VS/FS dispatch:** Only vertex + fragment pipelines trigger `ClipDistance[0]` lowering; pipelines containing tessellation, geometry, task, or mesh stages (`STAGES_NO_RELAY = 0x2 | 0x4 | 0x8 | 0x40 | 0x80`) skip relay lowering conservatively.
3. **Derived modules:** Handles derived vertex/fragment modules (such as specialization-folded or pool-feedback variants) consistently during pipeline creation so the lowered VS and FS stay matched at the exact same `<loc>`.
4. **C ABI allocation safety:** `pn_pso_clip_dist_vertex_alloc` and `pn_pso_clip_dist_fragment_alloc` validate pointers, wrap work in `catch_unwind`, allocate output buffers with `malloc` (freed by the C caller), and return clear null/error states on failure.

## Pipeline-pair lowering sequence (`relay_cache.rs`)

```text
  vkCreateShaderModule (vka_shader.c)
       |
       +--> pn_pso_relay_note(module, words)
              - Records original words only when CLIP_DIST_LOWER (bit 3) is set
                and the module is eligible (vertex or fragment stage)
       |
  Pipeline Creation (vka_pso.c)
       |
       +--> pn_pso_stages_pick(vs, fs, ...)
              1. Reject pipelines with STAGES_NO_RELAY (tess / geom / task / mesh)
              2. Check clip_dist_scan(vs_words) != 0 (fast no-op for normal shaders)
              3. Compute loc = clip_dist_joint_free_loc(vs_words, fs_words, max_locs)
                 - None -> decline lowering cleanly (do not emit invalid SPIR-V)
              4. Lower VS: lower_clip_dist_vertex(vs_words, loc)
              5. Lower FS: lower_clip_dist_fragment(fs_words, loc)
              6. Create VkShaderModule pair via relay_make callback and cache it
              7. On either module's destruction (pn_pso_relay_forget), drop derived pair
```

## C ABI surface (`engine/include/pn_pso.h`)

| Function | Signature Summary | Ownership / Error Semantics |
|---|---|---|
| `pn_pso_clip_dist_scan` | `(w: *const u32, nw: usize) -> u32` | Pure scan returning `PN_PSO_CLIP_*` bitmask; `0` on null or empty input |
| `pn_pso_clip_dist_vertex_alloc` | `(w, nw, out_loc, out_w, out_nw) -> i32` | Rewrites vertex module into `malloc`-backed buffer; `catch_unwind` guarded; C caller frees |
| `pn_pso_clip_dist_fragment_alloc` | `(w, nw, in_loc, out_w, out_nw) -> i32` | Rewrites fragment module into `malloc`-backed buffer; `catch_unwind` guarded; C caller frees |

All three entry points treat malformed magic words, truncated headers, or non-matching execution models safely without panicking across the FFI boundary.

## Verification status and unproven claims

Host and SPIR-V validation status:

- **Unit tests (`crates/rt-pso`):** Cover `clip_dist_scan` bit flags, standalone `float` and `float[N]` lowering, trailing `gl_PerVertex` struct member lowering, paired fragment discard emission, `clip_dist_joint_free_loc` exhaustion/collision cases, `DEC_INVARIANT = 18`, `DEC_STREAM = 29`, and cache bounds.
- **`spirv-val.exe`:** Lowered vertex and fragment SPIR-V outputs were validated with Khronos `spirv-val.exe` confirming zero invalid decorations, valid `OpSelectionMerge` CFG dominance, and matching entry point interfaces.
- **Unproven on real hardware:** The *Demon Slayer -Kimetsu no Yaiba- The Hinokami Chronicles 2* `SIGSEGV` reported on Mali hardware (when `shaderClipDistance` is absent) **should** be fixed by this lowering, pending a real device verification run on affected Mali silicon.

## Known follow-up: `vka_shader_tex_module`

Some secondary shader variants are created through `vka_shader_tex_module` (`engine/gfx/vk_android/vka_shader.c:1105`) rather than the primary `vkCreateShaderModule` hook. Routing those texture-keyed derived modules through the same `!V.clip_dist` relay-cache path remains a tracked follow-up item so no secondary vertex module can slip past lowering on devices without `shaderClipDistance`.

## Related documentation

- [poco-g720-resilience-guards.md](poco-g720-resilience-guards.md): Mali-G720 `r49p1` resilience guards and field reports.
- [../README.md](../README.md): Core architecture overview and `crates/rt-pso` crate layer role.

## Authorship and attribution

- **Author and implementation:** `davdxpx` (`crates/rt-pso/src/clip_dist.rs`, `crates/rt-pso/src/relay_cache.rs`, `engine/gfx/vk_android/vka_dev.c`, `engine/gfx/vk_android/vka_shader.c`, `engine/include/pn_pso.h`).
- **License:** `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.
