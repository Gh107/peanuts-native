# Render-Target Serial Pass-Keep and C Helper Retirement

## Summary

Switch games using NVN frequently copy `NVNtexture` handle structs by value across stack frames and command-recording helpers. When two consecutive `SetRenderTargets` commands bind the exact same underlying texture through two different struct addresses, a pointer-only equality check concludes the render target changed, prematurely ending the active Vulkan render pass and flushing the tile cache back to DRAM.

ABI `1.9` of `crates/rt-rendergraph` introduces `PN_RG_RULE_RT_SERIAL_KEEP` (`1 << 14`, opt-in and excluded from `PN_RG_RULES_DEFAULT = 0x2f80`), which compares render-target textures by their initialization serial when valid and keeps the render pass open across value-copied handles. Alongside this rule, five pure C headers and six C unit-test/benchmark files (`11` files, `-713` C lines) were migrated cleanly into `crates/rt-rendergraph/src/helpers.rs` and `crates/rt-rendergraph/src/ub_defer.rs`.

This work is authored by `davdxpx` (`0e2244f5ca`, `1adbcdc5f5`, `3d3c6cbc14`, and merge `ee04bc1b04`).

## The value-copied handle problem

```text
  Pass A: nvnCommandBufferSetRenderTargets(..., &tex_copy_1, ...)
          tex_copy_1 address = 0x7ff0_1000, magic = 'TEX\0', serial = 42

  Pass B: nvnCommandBufferSetRenderTargets(..., &tex_copy_2, ...)
          tex_copy_2 address = 0x7ff0_2400, magic = 'TEX\0', serial = 42

  Pointer-only comparison: 0x7ff0_1000 != 0x7ff0_2400  --> FALSE pass split!
  Serial-aware comparison: serial 42 == serial 42       --> PASS KEPT OPEN!
```

On mobile tile GPUs, every unnecessary pass split forces a full GMEM / tile-SRAM store followed by a reload at the start of the next pass. `PN_RG_RULE_RT_SERIAL_KEEP` eliminates false splits caused solely by copied `NVNtexture` wrapper structs while keeping `PN_RG_RULES_DEFAULT` conservative (`0x2f80`, with `PN_RG_RULES_DEFAULT & PN_RG_RULE_RT_SERIAL_KEEP == 0`).

## Exact rule definition and ABI `1.9`

In [abi.rs](../../../../crates/rt-rendergraph/src/abi.rs):

```rust
/// ABI 1.9: identify render-target textures by their initialization serial (when both serials
/// are non-zero) rather than raw object pointer, keeping passes open across value-copied handles.
pub const PN_RG_RULE_RT_SERIAL_KEEP: u32 = 1 << 14;
```

- Decimal value: `16384` (`0x4000`).
- Combined with `PN_RG_RULES_DEFAULT` (`12160` / `0x2f80`): `DM_VK_RG_RULES=28544` (`0x6f80`).
- Kept **opt-in** in `PN_RG_RULES_DEFAULT`, guarded by a unit test in `abi.rs`:
  `assert_eq!(PN_RG_RULES_DEFAULT & PN_RG_RULE_RT_SERIAL_KEEP, 0);`.

### `magic == MAGIC('T','E','X',0)` guard in `vka_draw.c`

Not every pointer passed through historical NVN replay paths is guaranteed to reference a fully initialized `tex_t` header. Reading `serial` blindly from an uninitialized or sentinel pointer risks bogus matches or invalid memory access. In [vka_draw.c](../../../../engine/gfx/vk_android/vka_draw.c) lines 458-462:

```c
static int tex_same(const tex_t *a, const tex_t *b, bool ser) {
    uint64_t sa = ser && a && a->magic == MAGIC('T', 'E', 'X', 0) ? a->serial : 0;
    uint64_t sb = ser && b && b->magic == MAGIC('T', 'E', 'X', 0) ? b->serial : 0;
    return pn_rg_tex_same((uint64_t)(uintptr_t)a, sa, (uint64_t)(uintptr_t)b, sb, ser);
}
```

`rt_same` (lines 463-472) reads `ser = pn_rg_rule_on(DRAW_LIVE_I32(rg_rules, -1), PN_RG_RULE_RT_SERIAL_KEEP)` once per comparison and calls `tex_same` for both the depth attachment and up to `8` color attachments. When `ser` is false, `a` or `b` is null, or `magic` does not equal `MAGIC('T', 'E', 'X', 0)`, the serial collapses to `0` and `pn_rg_tex_same` falls back to pointer comparison.

### 1-bit domain tag in `shadow.rs`

Inside [shadow.rs](../../../../crates/rt-rendergraph/src/shadow.rs), `att_identity` hashes attachment state into a 64-bit identity key using FNV-1a. Commit `1adbcdc5f5` discovered and eliminated a subtle cross-domain collision: if a real texture had `serial == 0x100` and a fallback pointer happened to equal `0x100`, an untagged hash could equate two unrelated attachments.

`view_identity_tagged` prepends a 1-bit domain tag to the hash input array:

```rust
pub(crate) fn att_identity(
    tex_ptr: u64,
    serial: u64,
    has_view: bool,
    view: &[u16; 8],
    use_serial: bool,
) -> u64 {
    let (domain, key) = if use_serial && serial != 0 {
        (1, serial)
    } else {
        (0, tex_ptr)
    };
    view_identity_tagged(domain, key, has_view, view)
}
```

| Condition | Domain Tag | Key Field | Guaranteed Disjoint From |
|---|---:|---|---|
| `use_serial && serial != 0` | `1` | `serial` | Any pointer-keyed entry (`domain = 0`) even at identical numeric values |
| `!use_serial \|\| serial == 0` | `0` | `tex_ptr` | Any serial-keyed entry (`domain = 1`) even at identical numeric values |

Unit tests in `shadow.rs` verify:

- `att_identity(0x100, 0x100, true, &v, true) != att_identity(0x100, 0x100, true, &v, false)`
- `att_identity(0x100, 0x100, false, &v, true) != att_identity(0x100, 0, false, &v, true)`
- `copied_handle_set_rt_keeps_pass_open_with_rt_serial_keep`: confirms two distinct handle pointers carrying the same non-zero serial collapse `2` passes down to `1` pass when `PN_RG_RULE_RT_SERIAL_KEEP` is enabled.

## Retirement of 11 C/H files (`-713 C-LOC`)

In commits `0e2244f5ca` and `1adbcdc5f5`, five pure logic headers from `engine/gfx/vk_android/` and six host test/benchmark files from `engine/host/tests/` were ported into Rust inside `crates/rt-rendergraph` and deleted from the tree:

### Deleted production headers (5 files, `-263` lines)

| Deleted Header | Lines Removed | Rust Destination | Exported C ABI Symbols |
|---|---:|---|---|
| `engine/gfx/vk_android/vka_bindprog.h` | `20` | `crates/rt-rendergraph/src/helpers.rs` | `pn_rg_bindprog_mask` |
| `engine/gfx/vk_android/vka_dloop.h` | `29` | `crates/rt-rendergraph/src/helpers.rs` | `pn_rg_dloop_action`, `pn_rg_dfeed_split` |
| `engine/gfx/vk_android/vka_draw_range.h` | `21` | `crates/rt-rendergraph/src/helpers.rs`; the index span `crates/rt-vk-backend/src/index.rs` | `pn_rg_arg_span`, `pn_rg_expanded_count` |
| `engine/gfx/vk_android/vka_imgstore.h` | `14` | `crates/rt-rendergraph/src/helpers.rs` | `pn_rg_keeps_color_store` |
| `engine/gfx/vk_android/vka_ub_defer.h` | `179` | `crates/rt-rendergraph/src/ub_defer.rs` | `pn_rg_ub_memo_*`, `pn_rg_ub_reset`, `pn_rg_ub_touched_since`, `pn_rg_ub_free`, `pn_rg_ub_overlaps`, `pn_rg_ub_apply`, `pn_rg_ub_defer` |

### Deleted C unit tests and benchmarks (6 files, `-450` lines)

| Deleted File | Lines Removed | Replacement |
|---|---:|---|
| `engine/host/tests/bench_android_ubdefer.c` | `51` | Rust unit tests / benchmarks in `rt-rendergraph` |
| `engine/host/tests/t_android_bindprog.c` | `46` | Unit tests in `crates/rt-rendergraph/src/helpers.rs` |
| `engine/host/tests/t_android_dloop.c` | `54` | Unit tests in `crates/rt-rendergraph/src/helpers.rs` |
| `engine/host/tests/t_android_draw_range.c` | `33` | Unit tests in `crates/rt-rendergraph/src/helpers.rs` |
| `engine/host/tests/t_android_imgstore_dc.c` | `28` | Unit tests in `crates/rt-rendergraph/src/helpers.rs` |
| `engine/host/tests/t_android_ubdefer.c` | `238` | Unit tests in `crates/rt-rendergraph/src/ub_defer.rs` |

Total deleted across the 11 C/H files: `263 + 450 = 713` C lines (`-713 C-LOC`). Knowledge ledger entries for the five retired headers were closed in commit `3d3c6cbc14`, and `scripts/c_subsystem_baseline.json` plus `engine/host/tests/Makefile` were updated in the same series.

### Overview of migrated helper modules

#### `crates/rt-rendergraph/src/helpers.rs`

- **`pn_rg_dloop_action` / `pn_rg_dfeed_split`:** Decides whether a depth-sampling draw marks `R.dread`, keeps the open pass alive via a feedback loop, or splits the pass (`DM_VK_DEPTH_FEEDBACK_SPLIT`).
- **`pn_rg_arg_span` / `pn_rg_expanded_count`:** Computes overflow-safe byte spans for strided indirect draw arguments, and host-expanded quads or line loops.
- **`pn_rg_keeps_color_store`:** Determines whether a draw keeps color attachment `storeOp` values compatible with an open render pass.
- **`pn_rg_bindprog_mask`:** Returns the exact graphics stage bits replaced by a `BindProgram` record (`PN_RG_BINDPROG_COMPUTE = 0x20` never masks graphics stages).

#### `crates/rt-rendergraph/src/ub_defer.rs`

- Manages deferred inline uniform-buffer update queues (`PnRgUbQueue`) across render passes using Rust-owned memory (`pn_rg_ub_free` releases the queue).
- Commit `1adbcdc5f5` hardened `ub_defer.rs` against edge cases in overlap detection, memoization slots (`pn_rg_ub_memo_slot`, `pn_rg_ub_memo_find`, `pn_rg_ub_memo_put`, `pn_rg_ub_memo_prev`), and flush-boundary tracking (`pn_rg_ub_touched_since`, `pn_rg_ub_overlaps`, `pn_rg_ub_apply`, `pn_rg_ub_defer`).

```text
  Before: vka_draw.c -> 5 separate C headers + 6 C test binaries (-713 C-LOC)
  After:  vka_draw.c -> pn_rendergraph.h (cbindgen) -> rt-rendergraph
                                                         |-- abi.rs      (RT_SERIAL_KEEP)
                                                         |-- shadow.rs   (1-bit domain tag)
                                                         |-- helpers.rs  (4 former headers)
                                                         +-- ub_defer.rs (former vka_ub_defer.h)
```

## Verified device measurements (`wave3` tip `005ea8a80e`)

On the tested `wave3` branch tip `005ea8a80e` (which carries the `RT-Serial-Pass-Keep` feature merge `ee04bc1b04`, the magic guard, the 1-bit domain tag, and the 11-file C retirement), live smoke runs confirmed parity and clean frame rates across both ARM Mali and Qualcomm Adreno backends:

| Device / Driver | Smoke Job ID | Title | Verified FPS | Notes |
|---|---|---|---|---|
| **Anbernic RG406V** (Mali-G57, stock `r40p0`) | `20261220-190553-392413-wave3-005ea8a80e-rg406v` | *Super Mario Bros. Wonder* (SMBW) | **`29.07 fps`** | Matches `PN_RG_RULES_DEFAULT` baseline with zero regression |
| **AYN Thor** (Adreno 740, Turnip) | `20261220-194144-413540-wave3-005ea8a80e-thor-turnip-r2` | *Super Mario Odyssey* (SMO) | **`59.77 fps`** | Locked near 60 Hz cap; clean pass planning |
| **AYN Thor** (Adreno 740, Turnip) | `20261220-194144-413540-wave3-005ea8a80e-thor-turnip-r2` | *Mario Kart 8 Deluxe* (MK8D) | **`59.81 fps`** | Locked near 60 Hz cap; matches baseline |
| **AYN Thor** (Adreno 740, Qualcomm stock) | `20261220-190555-392483-wave3-005ea8a80e-thor-qcom` | *Super Mario Odyssey* (SMO) | **`59.81 fps`** | Locked near 60 Hz cap; clean parity |

## `pn_rg_tex_same` truth table

`tex_same` passes `(ptr_a, serial_a, ptr_b, serial_b, use_serial)` to `pn_rg_tex_same`, where `serial_x` is already gated by `x && x->magic == MAGIC('T', 'E', 'X', 0)`:

| `use_serial` | `ptr_a == ptr_b` | `serial_a` / `serial_b` | Result | Reason |
|---:|---:|---|---|---|
| `false` | `true` | ignored | `1` (same) | Rule disabled; identical pointer |
| `false` | `false` | ignored | `0` (different) | Rule disabled; distinct pointers |
| `true` | `true` | any | `1` (same) | Identical pointer (even if serial is `0` or magic fails) |
| `true` | `false` | both non-zero and equal | `1` (same) | Value-copied handle referencing the same initialized texture |
| `true` | `false` | both non-zero and unequal | `0` (different) | Two distinct initialized textures |
| `true` | `false` | either is `0` (missing or bad magic) | `0` (different) | Conservative fallback to pointer inequality |

## Testing and diagnostic checklist

When evaluating `PN_RG_RULE_RT_SERIAL_KEEP` on a new title:

1. Run baseline with `DM_VK_RG_RULES=-1` (`12160` / `0x2f80`) and record FPS, stored bandwidth, and render-pass count per frame.
2. Run comparison with `DM_VK_RG_RULES=28544` (`0x6f80` = default plus `1 << 14`) on the exact same route and driver.
3. Verify zero new `[RED]` errors and visually inspect UI overlays, shadow maps, and multi-target post-processing passes for stale content.
4. Keep `DM_VK_RG_SHADOW=1` off during FPS comparisons because shadow planning adds `0.2 to 0.5 ms` of replay CPU per frame under `B1 | B2 | B3` (per `peanuts-docs/reference/env_switches.tsv`).
5. Check that `rt-rendergraph` unit tests pass offline (`cargo test --offline -p rt-rendergraph`), including `copied_handle_set_rt_keeps_pass_open_with_rt_serial_keep` and the domain-tag disjointness assertions in `shadow.rs`.

## ABI parity and ledger updates

The migration kept the C/Rust boundary strictly single-sided:

- `engine/include/pn_rendergraph.h` is generated by `cbindgen` from `crates/rt-rendergraph` and checked by `rt-rendergraph`'s header parity test.
- `engine/gfx/vk_android/vka_rg_facts.c` and `engine/gfx/vk_android/vka_draw.c` call the generated `pn_rg_*` entry points without duplicating any helper logic in C.
- `peanuts-docs/development/core/ledger/vka_draw.c.tsv` retains open ledger rows tied to the remaining C code, while the five retired header ledgers were closed in commit `3d3c6cbc14`.
- `scripts/c_subsystem_baseline.json` tracks the permanent `-713 C-LOC` reduction so deleted helpers cannot silently creep back into C headers.

## Why `RT_SERIAL_KEEP` remains opt-in for now

Keeping `PN_RG_RULE_RT_SERIAL_KEEP` out of `PN_RG_RULES_DEFAULT` (`0x2f80`) follows the repo's disciplined promotion policy:

1. **Zero risk to unrelated titles:** Games that never copy `NVNtexture` structs by value already get full pass coalescing under pointer comparison.
2. **Explicit magic validation:** Even when enabled via `DM_VK_RG_RULES=28544` (`0x6f80`), the `MAGIC('T', 'E', 'X', 0)` check and the 1-bit domain tag prevent cross-domain collisions or reads from non-texture structs.
3. **Clear promotion criteria:** Broader multi-title corpus and live ABBA testing (measuring pass-split counts before and after enabling bit 14) will decide whether to fold `1 << 14` into `PN_RG_RULES_DEFAULT` in a future ABI revision.

## Verification status

- Host tests: `rt-rendergraph` unit tests cover `PN_RG_RULE_RT_SERIAL_KEEP`, `pn_rg_tex_same`, `view_identity_tagged` domain disjointness, `helpers.rs`, and `ub_defer.rs`.
- Device checks: RG406V SMBW (`29.07 fps`), Thor Turnip SMO (`59.77 fps`) and MK8D (`59.81 fps`), and Thor Qualcomm Stock SMO (`59.81 fps`) confirmed clean parity after `ee04bc1b04`.

## Related documentation

- [tbdr-depth-stencil-dont-care.md](tbdr-depth-stencil-dont-care.md): Full breakdown of `PN_RG_RULES_DEFAULT = 12160` (`0x2f80`) and bandwidth measurements.
- [../validation/runtime-parts.md](../validation/runtime-parts.md): Render-graph shadow validation and corpus evidence.
- [../ci-and-governance.md](../ci-and-governance.md): C subsystem line-count ratchet and ledger closure rules.

## Authorship and attribution

- **Author and implementation:** `davdxpx` (`0e2244f5ca`, `1adbcdc5f5`, `3d3c6cbc14`, `ee04bc1b04`).
- **License:** `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.
