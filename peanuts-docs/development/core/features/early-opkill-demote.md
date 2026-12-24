# Early OpKill to OpDemoteToHelperInvocation Lowering

Author: `davdxpx` (clean-room implementation in `rt-pso` and `vka_shader.c`).

Status: Rust SPIR-V lowering pass, C ABI exports, `relay_cache.rs` integration, `V.demote` device feature caching in `vka_dev.c`, and `vka_shader.c` wiring are implemented and unit-tested. The rewrite itself was checked on an Adreno 740 in another tree of this engine (see below); this code has not run on a device yet.

## Problem and Motivation

Fragment shaders in Switch titles commonly run an early alpha test, depth clip, or mask rejection before sampling textures with implicit derivatives or evaluating screen-space gradients:

```glsl
if (alpha < cutoff) {
    discard;
}
vec4 albedo = texture(albedoTex, uv);   // OpImageSampleImplicitLod
vec3 dx = dFdx(worldPos);               // OpDPdx
```

In SPIR-V emitted for older execution environments, `discard` lowers to `OpKill` (opcode `252`). `OpKill` is a function terminator that carries legacy termination semantics. When `OpKill` appears before implicit-derivative operations in a fragment shader, mobile GPU compilers face a subtle correctness constraint across each 2x2 pixel quad: if one lane exits early, neighboring lanes that survive still require valid derivative operands. Different drivers resolve this in ways that can hurt occupancy, widen helper-invocation lifetimes, or emit extra synchronization around quad boundaries.

`OpDemoteToHelperInvocation` (opcode `5380`, Vulkan 1.3 core feature `shaderDemoteToHelperInvocation` / capability `5379`) explicitly expresses the semantics that games expect for fragment discard: the lane becomes a helper invocation whose output, depth, and memory writes are suppressed, while quad derivative semantics remain well-defined.

This pass runs at shader-module creation time in `rt-pso` (not in the offline shader build chain, so `DMSH_VK_CHAIN` and existing shader libraries do not change). It is strictly gated by the physical/logical device's `shaderDemoteToHelperInvocation` capability: when disabled, the pass is a byte-identical no-op.

## Architecture and Pipeline Flow

```mermaid
flowchart TD
    A["vkCreateShaderModule (rt-vk-backend pipeline/driver.rs)"] --> B{"V.demote != 0?"}
    B -->|"No (Vulkan < 1.3, no feature or DM_VK_DEMOTE_KILL=0)"| C["Pass SPIR-V unchanged to the driver"]
    B -->|"Yes"| D["demote_early_kill(words, true)"]
    D --> E{"Fragment entry point?"}
    E -->|"No (VS/TCS/TES/GS/CS/TS/MS)"| C
    E -->|"Yes"| F{"Any OpKill in void fn before implicit derivative?"}
    F -->|"No (late kill, no deriv, non-void, already demote)"| C
    F -->|"Yes"| G["Insert OpCapability 5379 if missing<br/>Insert OpExtension if SPIR-V < 1.6 and missing<br/>Replace early OpKill with OpDemoteToHelperInvocation + OpBranch to the block after its if"]
    G --> H["Submit rewritten module to the driver"]
```

Derived modules created internally by `crates/rt-pso/src/relay_cache.rs` (texture-pool relay pairs, specialization-folded modules, and `ClipDistance[0]` lowered pairs) go to the driver through `relay_make`. To cover those modules identically, `pn_pso_relay_init` accepts `PN_PSO_INIT_DEMOTE_KILL` (bit 4, value `16`), and `make_module` applies `demote_early_kill_made` alongside `pos_invariant_made`.

### What follows `OpDemoteToHelperInvocation`

In SPIR-V binary encoding:

- `OpKill` (`252`) is a **block termination instruction** with length `1` and no operands.
- `OpDemoteToHelperInvocation` (`5380`) is a **non-terminating instruction** with length `1` and no operands.

Because `OpDemoteToHelperInvocation` does not terminate its basic block, simply overwriting opcode `252` with `5380` produces invalid SPIR-V. Every replacement must be followed by a valid terminator.

The pass first wrote `OpReturn` there. That ends the pixel just as `OpKill` did: it never reaches the samples, and its quad neighbours still have no derivatives. On an Adreno 740 (Turnip 27.0.0-R2) Crysis 3 Remastered's crates turned one flat colour while their dithered fade ran, with the pass on. So the helper has to go on:

| Candidate | SPIR-V validity | What the helper does | Choice |
| --- | --- | --- | --- |
| `OpDemoteToHelperInvocation` alone | Invalid (block lacks a terminator) | - | Rejected |
| `OpDemoteToHelperInvocation; OpUnreachable` | Valid | Undefined when it runs | Rejected |
| `OpDemoteToHelperInvocation; OpReturn` | Valid in `void` functions | Stops before the samples | Only where there is no block to go on to |
| `OpDemoteToHelperInvocation; OpBranch` to the merge block of the kill's `if` | Valid: the `if` has no `else`, so its header branches to that block too, and every ID used there is still defined on all paths | Runs the samples and gives its neighbours their derivatives | **Selected** |

The kill keeps the `OpReturn` when its `if` has an `else` (the merge block may use IDs only the other arm defines), when the merge block starts with `OpPhi` (it would need a value for the new edge) or ends nowhere (`OpUnreachable`), and when the block with the kill is no arm of an `if` of its own: one that a loop or a `switch` is left to. `if (c) break;` branches straight to such a block, and a kill there must not lead back into the loop.

Code after a discard now runs in the discarded pixels too, as it does on the console: `DM_VK_DEMOTE_KILL=0` leaves `OpKill` as it was, for a comparison.

For non-void helper functions, non-entry helper functions (which return to a caller instead of terminating the fragment invocation), and entry points shared with any non-Fragment execution model, the pass leaves `OpKill` untouched as a safe conservative fallback.

## SPIR-V Encoding Details

Exact numeric constants used in `crates/rt-pso/src/demote_kill.rs`:

| Symbol | Value | Role |
| --- | --- | --- |
| `SPV_MAGIC` | `0x0723_0203` | Module header validation |
| `SPV_VERSION_1_6` | `0x0001_0600` | Threshold between core and extension declaration |
| `OP_EXTENSION` | `10` | Extension declaration instruction |
| `OP_ENTRY_POINT` | `15` | Stage check (`MODEL_FRAGMENT = 4`) |
| `OP_CAPABILITY` | `17` | Capability declaration instruction |
| `OP_TYPE_VOID` | `19` | Identifies `void` function return types |
| `OP_FUNCTION` / `OP_FUNCTION_END` | `54` / `56` | Per-function analysis scope |
| `OP_KILL` | `252` | Source instruction (length 1) |
| `OP_RETURN` | `253` | Paired terminator (length 1) |
| `OP_DEMOTE_TO_HELPER_INVOCATION` | `5380` | Target instruction (length 1) |
| `CAP_DEMOTE_TO_HELPER_INVOCATION` | `5379` | Shared ID for `DemoteToHelperInvocation` and `DemoteToHelperInvocationEXT` |
| `EXT_DEMOTE_NAME` | `"SPV_EXT_demote_to_helper_invocation"` | Encoded as 10 words (1 opcode word + 9 NUL-padded UTF-8 words) |

### Section Ordering Rules

SPIR-V Section 2.4 requires `OpCapability` instructions to precede all `OpExtension` instructions, which must in turn precede `OpExtInstImport`, `OpMemoryModel`, and `OpEntryPoint`. The pass tracks two exact insertion offsets during Pass 1:

1. `last_cap_end`: immediately after the last leading `OpCapability` instruction (or word `5` if none exist).
2. `last_ext_end`: immediately after the last `OpExtension` instruction (or `last_cap_end` if none exist).

When `last_cap_end == last_ext_end`, the rewriter explicitly emits `OpCapability 5379` first and `OpExtension "SPV_EXT_demote_to_helper_invocation"` second.

### Extension Gate by SPIR-V Version

- **SPIR-V `< 1.6` (`w[1] < 0x0001_0600`):** inserts both `OpCapability 5379` (if absent) and `OpExtension "SPV_EXT_demote_to_helper_invocation"` (if absent), satisfying `spirv-val --target-env vulkan1.3` for modules built against SPIR-V 1.0 through 1.5.
- **SPIR-V `>= 1.6` (`w[1] >= 0x0001_0600`):** `OpDemoteToHelperInvocation` is core; inserts only `OpCapability 5379` (if absent) and avoids emitting an unnecessary `OpExtension`.

### Implicit-Derivative Opcode Set

An `OpKill` inside a `void` function is classified as "early" when its instruction offset precedes the maximum offset of any instruction in this set within the same function:

| Opcode | Name |
| --- | --- |
| `87` | `OpImageSampleImplicitLod` |
| `89` | `OpImageSampleDrefImplicitLod` |
| `91` | `OpImageSampleProjImplicitLod` |
| `93` | `OpImageSampleProjDrefImplicitLod` |
| `104` | `OpImageQueryLod` |
| `207` / `208` / `209` | `OpDPdx` / `OpDPdy` / `OpFwidth` |
| `210` / `211` / `212` | `OpDPdxFine` / `OpDPdyFine` / `OpFwidthFine` |
| `213` / `214` / `215` | `OpDPdxCoarse` / `OpDPdyCoarse` / `OpFwidthCoarse` |

Explicit-LOD ops (`OpImageSampleExplicitLod`, `OpImageFetch`, etc.) do not compute quad derivatives and do not trigger rewriting. An `OpKill` that appears after the last implicit-derivative op in the function is left as `OpKill`.

### Worked Binary Encoding Example

For a pre-1.6 fragment shader containing one early `OpKill` before `OpImageSampleImplicitLod`:

- Input header: `[0x0723_0203, 0x0001_0500, generator, bound, schema]` (unchanged; `bound` is not incremented because no new `<id>` is allocated).
- Inserted capability: `[0x0002_0011, 5379]` (`OpCapability DemoteToHelperInvocation`).
- Inserted extension: `[0x000A_000A, "SPV_", "EXT_", "demo", "te_t", "o_he", "lper", "_inv", "ocat", "ion\0"]` (10 words, little-endian).
- Replaced instruction: `[0x0001_00FC]` (`OpKill`) becomes `[0x0001_1504, 0x0002_00F9, merge]` (`OpDemoteToHelperInvocation`, `OpBranch` to the block after the `if`).

Net size delta for this module is `+14` words (`+56` bytes): `+2` capability words, `+10` extension words, and `+2` words for the `OpBranch`.

## Rust and C ABI Boundary

All rewriting logic lives in `crates/rt-pso/src/demote_kill.rs` with zero external crate dependencies.

Exports generated into `engine/include/pn_pso.h` via `cbindgen`:

- `PN_PSO_INIT_DEMOTE_KILL` (`16`): bit 4 of the `fold` bitmask passed to `pn_pso_relay_init`.

In `engine/gfx/vk_android/vka_dev.c`, `engine/gfx/vk_android/vka_shader.c` and `crates/rt-vk-backend/src/pipeline/driver.rs`:

1. `vka_dev.c` caches `V.demote = dev_v13 ? (int)f13.shaderDemoteToHelperInvocation : 0;` directly from the `dev_v13`-gated `VkPhysicalDeviceVulkan13Features` struct passed to `vkCreateDevice` (never from physical-device properties alone).
2. `vka_shader_open()` in `vka_shader.c` hands it over once (`PnVkbModuleDevice::demote`) and sets `PN_PSO_INIT_DEMOTE_KILL` in `fold`.
3. `Driver::demoted` in `driver.rs` lowers the words of every module on its way to the driver (no pool feedback, pool feedback rewrite, pool feedback refusal, and late twin creation), keeping early and late twins symmetric.

### Optional Pre-1.3 Extension Follow-Up

On Vulkan 1.2 devices that expose `VK_EXT_shader_demote_to_helper_invocation` without Vulkan 1.3, `V.demote` stays `0` today. A future patch can optionally probe and enable that extension in `vka_dev.c`.

## Multi-GPU Matrix

Expected behavior across supported backends (all unmeasured on real hardware and stated with "should"):

| Backend / Driver | Expected Behavior | Caveat / Risk |
| --- | --- | --- |
| Qualcomm Adreno Turnip | Should accept `OpDemoteToHelperInvocation` cleanly on Vulkan 1.3 and keep quad derivatives well-defined on early-discard shaders. | Needs ABBA visual and shader-time checks on alpha-tested foliage and particle titles. |
| Qualcomm Adreno Stock | Should avoid extra helper-invocation lifetime widening where the driver exposes `shaderDemoteToHelperInvocation`. | Older 512.x drivers must be checked for compiler regressions on `OpDemoteToHelperInvocation`. |
| Arm Mali Stock (TBDR) | Should use native demote semantics in fragment shading on Vulkan 1.3 Valhall/Immortalis GPUs. | Early-Z interaction with `EarlyFragmentTests` twins stays safe because both twins receive the same lowering. |
| Arm Mali PanVK | Should compile cleanly when Vulkan 1.3 `shaderDemoteToHelperInvocation` is reported true. | If PanVK ever misreports or fails on specific modules, `V.demote` can be gated behind a HAL default in a follow-up patch. |
| Imagination PowerVR | Should remain a no-op on pre-1.3 drivers and use demote on 1.3 drivers that advertise the feature. | Requires real-device testing on PowerVR hardware before assuming performance improvement. |
| Desktop Vulkan 1.3 (RADV, NVK, ANV) | Should compile cleanly and preserve identical fragment outputs on early-discard shaders. | Minimal expected frame-time difference compared to mobile TBDR compilers. |

## Safety and Failure Modes

1. **Device lacks `shaderDemoteToHelperInvocation`:** `V.demote` stays `0` and `PN_PSO_INIT_DEMOTE_KILL` is not set. Both `Driver::demoted` and `make_module` skip lowering completely with zero memory allocation.
2. **Idempotence across double-wrapping:** because no early `OpKill` is left, running the pass a second time finds zero `OpKill` instructions before derivatives and returns `None` immediately.
3. **Malformed SPIR-V input:** truncated headers, zero word-length instructions, or instructions extending past `w.len()` cause `demote_early_kill_counted` to return `None`, forwarding the original bytes to the driver untouched.
4. **Non-fragment stages:** vertex, tessellation, geometry, compute, task, and mesh modules lack `ExecutionModel Fragment` and return `None` immediately.
5. **Non-void helper functions:** functions whose return type is not registered by `OpTypeVoid` are skipped so `OpReturn` is never emitted in a function that requires `OpReturnValue`.
6. **Panic containment:** `Driver::demoted` and `demote_early_kill_made` wrap the rewrite in `std::panic::catch_unwind`, going on without it on any unexpected panic instead of unwinding into C.
7. **Shader chain invariance:** lowering runs at replay `vkCreateShaderModule` time, so `DMSH_CHAIN`, `DMSH_VK_CHAIN`, `DMSH_VK_ABI`, and on-disk shader libraries remain unchanged.
8. **Duplicate capability/extension guard:** existing `OpCapability 5379` or `OpExtension "SPV_EXT_demote_to_helper_invocation"` declarations are detected in Pass 1 and never emitted twice.
9. **Interaction with `pool_fb` early-Z twins:** `Driver::demoted` runs after `pool_reads` on both the early module and its late twin. Because `pn_pso_facts_note` treats both `OpKill` and `OpDemoteToHelperInvocation` as `discard = true`, planner facts and early-test eligibility stay consistent.

## Verification and Tests

Unit tests in `crates/rt-pso/src/demote_kill.rs`:

- `capability_off_is_byte_identical_noop`
- `early_kill_before_implicit_sample_adds_ext_and_cap_pre_1_6` (checks `OpCapability` precedes `OpExtension`, `OpKill` removed, `OpDemoteToHelperInvocation` + `OpReturn` emitted)
- `demoted_helper_goes_on_to_the_sample` (branch to the merge block, nested `if`, and the `OpPhi` and `else` cases that keep `OpReturn`)
- `spirv_1_6_adds_capability_without_extension`
- `derivative_family_triggers_lowering` (covers all 14 implicit-derivative opcodes)
- `kill_after_derivative_and_no_derivative_are_untouched`
- `mixed_early_and_late_kills_rewrite_only_early`
- `vertex_and_compute_stages_are_skipped`
- `already_demote_is_idempotent_and_existing_decls_not_duplicated`
- `helper_function_opkill_is_left_untouched`
- `multi_entry_point_vs_fs_rewrites_only_fragment_entry_point`
- `shared_entry_point_with_non_fragment_stage_is_skipped`
- `non_void_helper_function_is_skipped`
- `invalid_and_truncated_modules_return_none`
- `a_kill_after_a_loop_does_not_go_back_into_it`
- `crates/rt-pso/tests/header.rs` (`checked_in_header_matches_cbindgen`)

### Commands Executed

```sh
cargo test --offline -p rt-pso --lib demote_kill
cargo test --offline -p rt-pso --test header
cargo fmt --check -p rt-pso
```

Note: `spirv-val.exe` was not present on `PATH` in this Windows build environment; external `spirv-val --target-env vulkan1.3` validation should be executed in Linux CI or an environment with SPIRV-Tools installed.

### Not Yet Verified on Device

- No real-device rendering or frame-time measurements have been collected yet.
- Optional Vulkan 1.2 `VK_EXT_shader_demote_to_helper_invocation` enablement remains pending follow-up work.

## Author

Implementation, C ABI binding, tests, and documentation: `davdxpx` (`GPL-3.0-only`).
