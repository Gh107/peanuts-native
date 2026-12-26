# TBDR Depth and Stencil Don't-Care Rules (`PN_RG_RULES_DEFAULT`)

## Summary

Tile-Based Deferred Rendering (TBDR) GPUs such as ARM Mali and Qualcomm Adreno execute render passes inside fast on-chip tile memory (GMEM on Adreno, tile SRAM on Mali). Storing an unchanged or unread depth or stencil attachment back to external DRAM wastes substantial memory bandwidth, power, and frame time on every pass boundary.

Peanuts Native enables a verified six-rule default bitmask inside `crates/rt-rendergraph` (`PN_RG_RULES_DEFAULT = 12160`, hexadecimal `0x2f80`):

- **`B1` (`1 << 7`):** Fold inline uniform-buffer update ordering into the pass end barrier.
- **`B2` (`1 << 8`):** Keep deferred inline uniform-buffer updates across draw-induced pass splits.
- **`B3` (`1 << 9`):** Narrow quiet pass-end barriers to pixel stages so tilers overlap vertex binning.
- **`L7` (`1 << 10`):** Store unchanged depth or stencil aspects as `VK_ATTACHMENT_STORE_OP_NONE`.
- **`B3_EARLY` (`1 << 11`):** Run `B3` quiet-pass planning across memory-decided render conditions before replay resolution.
- **`B3_BUFFERS` (`1 << 13`):** Treat read-only pre-pixel buffer accesses as quiet for `B3` narrowing.

This default rule set and its compile-time verification were authored by `davdxpx` (`d01457b372`, `f5cda9f381`), and verified on the `wave2` branch tip `a39d830d43` (which includes `PN_RG_RULES_DEFAULT = 0x2f80` from `f5cda9f381`; current docs branch base `005ea8a80e`).

## Why TBDR attachment stores dominate mobile power and frame time

On immediate-mode desktop GPUs, a render pass whose depth or stencil attachment is never read again often hits L2 cache and evicts silently. On mobile TBDR architectures, every `vkCmdEndRendering` (or classic `vkCmdEndRenderPass`) flushes each tile back to external LPDDR memory unless the application explicitly marks the aspect as discarded (`VK_ATTACHMENT_STORE_OP_DONT_CARE`) or untouched (`VK_ATTACHMENT_STORE_OP_NONE`):

```text
  On-chip Tile Memory (Adreno GMEM / Mali Tile SRAM)
  +--------------------------------------------------+
  |  Color RT   |   Depth Aspect   |  Stencil Aspect |
  +--------------------------------------------------+
         |                 |                 |
         | STORE           | STORE_OP_NONE   | STORE_OP_NONE
         v                 | (no writeback)  | (no writeback)
  External LPDDR DRAM      X                 X
```

Even a single 1280x720 `D32_SFLOAT_S8_UINT` attachment costs `7.03 MiB` of uncompressed traffic per full-screen resolve (`4 B` depth + `1 B` stencil, aligned up to `8 B` per sample in typical tiled layouts). Across 15 to 21 render passes per frame, keeping `STORE_OP_STORE` on depth and stencil aspects that are never written or never consumed adds tens to hundreds of megabytes per frame of pure LPDDR writeback.

Dynamic rendering always accepts `VK_ATTACHMENT_STORE_OP_NONE` (promoted in Vulkan 1.4 / `VK_KHR_dynamic_rendering` + `VK_EXT_load_store_op_none`). Unlike `STORE_OP_DONT_CARE`, `STORE_OP_NONE` tells the driver that the pass does **not** write the attachment aspect at all, which preserves existing memory contents in case a later read occurs while still allowing the tiler to drop the writeback transaction completely.

## Exact anatomy of `PN_RG_RULES_DEFAULT = 12160` (`0x2f80`)

In [abi.rs](../../../../crates/rt-rendergraph/src/abi.rs), every render-graph optimization bit is documented, versioned, and verified by a compile-time `const _` assertion:

| Bit | Constant | Value (Dec / Hex) | ABI | Default | Purpose |
|---:|---|---|---|---:|---|
| 0 | `PN_RG_RULE_L1_DISCARD` | `1` / `0x0001` | 1.x | Off | Discard overwritten or dead attachments at pass end |
| 1 | `PN_RG_RULE_L2_CLEAR` | `2` / `0x0002` | 1.x | Off | Fold clears into pass-begin `loadOp` |
| 2 | `PN_RG_RULE_L3_CROSS_FRAME` | `4` / `0x0004` | 1.x | Off | Cross-frame pass analysis |
| 3 | `PN_RG_RULE_L4_TRANSIENT` | `8` / `0x0008` | 1.x | Off | Transient attachment classification |
| 4 | `PN_RG_RULE_L5_IMAGE_ONLY` | `16` / `0x0010` | 1.x | Off | Image-only pass optimization |
| 5 | `PN_RG_RULE_L6_OVERWRITE` | `32` / `0x0020` | 1.x | Off | Full-overwrite `LOAD_OP_DONT_CARE` |
| 6 | `PN_RG_RULE_C1_DUP_SLOTS` | `64` / `0x0040` | 1.x | Off | Duplicate slot coalescing |
| 7 | `PN_RG_RULE_B1_UB_BARRIER` | `128` / `0x0080` | 1.x | **On** | Order inline UB updates using the pass-end barrier |
| 8 | `PN_RG_RULE_B2_UB_KEEP` | `256` / `0x0100` | 1.x | **On** | Defer inline UB copies across draw-induced pass ends |
| 9 | `PN_RG_RULE_B3_END_NARROW` | `512` / `0x0200` | 1.4 | **On** | Narrow quiet pass-end barriers to pixel stages |
| 10 | `PN_RG_RULE_L7_DS_NONE` | `1024` / `0x0400` | 1.7 | **On** | Store unwritten depth/stencil aspects as `STORE_OP_NONE` |
| 11 | `PN_RG_RULE_B3_EARLY` | `2048` / `0x0800` | 1.7 | **On** | Plan `B3` across memory-decided render conditions early |
| 12 | `PN_RG_RULE_NO_COMPARE` | `4096` / `0x1000` | 1.8 | Off | Skip shadow comparison plan when `DM_VK_RG_SHADOW=0` |
| 13 | `PN_RG_RULE_B3_BUFFERS` | `8192` / `0x2000` | 1.8 | **On** | Exclude read-only pre-pixel buffer reads from `B3` loudness |
| 14 | `PN_RG_RULE_RT_SERIAL_KEEP` | `16384` / `0x4000` | 1.9 | Off | Opt-in serial-based RT identity ([rt-serial-pass-keep.md](rt-serial-pass-keep.md)) |
| 15 | `PN_RG_RULE_MARKS_ONLY` | `32768` / `0x8000` | 1.10 | Internal | The replay only queries B3 and L7 marks when comparison, L1 and L2 are off |

Summing the enabled bits:

```text
  128    (0x0080)  PN_RG_RULE_B1_UB_BARRIER
+ 256    (0x0100)  PN_RG_RULE_B2_UB_KEEP
+ 512    (0x0200)  PN_RG_RULE_B3_END_NARROW
+ 1024   (0x0400)  PN_RG_RULE_L7_DS_NONE
+ 2048   (0x0800)  PN_RG_RULE_B3_EARLY
+ 8192   (0x2000)  PN_RG_RULE_B3_BUFFERS
------------------------------------------
= 12160  (0x2f80)  PN_RG_RULES_DEFAULT
```

Commit `f5cda9f381` turned `PN_RG_RULES_DEFAULT` into an explicit hexadecimal literal accompanied by a compile-time assertion:

```rust
pub const PN_RG_RULES_DEFAULT: u32 = 0x2f80;
const _: () = assert!(
    PN_RG_RULES_DEFAULT
        == PN_RG_RULE_B1_UB_BARRIER
            | PN_RG_RULE_B2_UB_KEEP
            | PN_RG_RULE_B3_END_NARROW
            | PN_RG_RULE_L7_DS_NONE
            | PN_RG_RULE_B3_EARLY
            | PN_RG_RULE_B3_BUFFERS
);
```

When `DM_VK_RG_RULES` is `-1` (the default resolved through `pn_rg_rules`), the replay returns `PN_RG_RULES_DEFAULT` (`12160`). Passing `0` disables all rules for A/B testing; passing an explicit integer mask selects any exact subset.

## How each rule in the default mask operates

### `L7` (`PN_RG_RULE_L7_DS_NONE`, `1 << 10`): Depth and stencil `STORE_OP_NONE`

When a render pass begins with a depth or stencil target attached, `rt-rendergraph` scans forward from the pass's begin record up to the next work operation via `pn_rg_plan_ds`. For each aspect (depth and stencil tracked separately):

- If **nothing writes the aspect** inside the pass (no depth writes, no depth clear, no stencil writes, no stencil clear, no depth-buffer feedback store), the replay marks that aspect `VK_ATTACHMENT_STORE_OP_NONE`.
- If a draw enables depth write, stencil write, or clears the aspect, that aspect keeps `VK_ATTACHMENT_STORE_OP_STORE` unless another rule proves it dead.
- When a pass contains a render condition or state that cannot be decided safely, `rt-rendergraph` falls back conservatively to `STORE_OP_STORE`, ensuring **zero writes through `STORE_OP_NONE`**.

Why separate depth and stencil tracking matters: many Switch shaders bind a packed `D24_UNORM_S8_UINT` or `D32_SFLOAT_S8_UINT` image, perform depth testing and depth writes for opaque geometry, and leave stencil completely untouched (or vice versa in UI/mask passes). Marking the untouched aspect `STORE_OP_NONE` eliminates its writeback even when the paired aspect must be stored.

### `B1` (`1 << 7`) and `B2` (`1 << 8`): Inline uniform-buffer update batching

Switch games frequently issue inline uniform-buffer updates inside or immediately before render passes. Without `B1` and `B2`, every update forces either a standalone pipeline barrier or a premature pass flush:

- **`B1` (`PN_RG_RULE_B1_UB_BARRIER`):** Reuses the pass-end barrier to order the inline uniform-buffer copy immediately following it, removing the redundant pre-copy barrier.
- **`B2` (`PN_RG_RULE_B2_UB_KEEP`):** Leaves deferred inline updates queued across draw-induced pass splits (target changes, render-area changes, color-store changes) as long as transform feedback is inactive. Updates flush immediately before any other GPU work outside a pass, before any draw while mesh shaders run, before any draw whose vertex, index, indirect, storage, buffer-texture, or raw global memory ranges overlap the pending update, or at the end of a part or submission.

### `B3` (`1 << 9`), `B3_EARLY` (`1 << 11`), and `B3_BUFFERS` (`1 << 13`): Quiet pass-end narrowing

Mobile tilers gain major latency hiding when vertex binning for pass `N+1` overlaps fragment shading of pass `N`:

```text
  Without B3 (full barrier):
  [ Pass N: VS + Bin | FS ] ----(ALL_GRAPHICS barrier)----> [ Pass N+1: VS + Bin | FS ]

  With B3 (narrowed to pixel stages):
  [ Pass N: VS + Bin | FS ]
                       \----(FRAGMENT barrier)------------> [ Pass N+1: FS ]
                        \--> [ Pass N+1: VS + Bin runs concurrently! ]
```

- **`B3` (`PN_RG_RULE_B3_END_NARROW`):** Leaves a pass's end barrier pending (`rt-vk-backend` `exec/gbar.rs`, `pn_vkb_gbar_pass_end`). If the next pass's draws are quiet before their pixel shader (`pn_rg_plan_quiet`), the barrier waits only at fragment stages; any remaining dependency transfers to the next pass's end barrier.
- **`B3_EARLY` (`PN_RG_RULE_B3_EARLY`):** Extends `B3` to submissions containing memory-decided render conditions before the replay learns their outcomes. Every draw that a condition might skip is conservatively treated as drawn, so the plan can see more loud draws, never fewer. Submissions ending transform feedback skip early planning.
- **`B3_BUFFERS` (`PN_RG_RULE_B3_BUFFERS`):** Marks shaders whose pre-pixel stages only read buffer memory (storage buffers, texel buffers, raw global memory via `PN_RG_USE_BUF_READS`) as quiet for `B3`. Render targets live in images rather than buffers and reach buffer memory only through copies or dispatches, which already flush pending pass ends. Image and texture reads stay loud.

## Verified multi-GPU hardware measurements (`wave2` tip `a39d830d43`)

Before flipping `PN_RG_RULES_DEFAULT` from `0x380` (`B1 | B2 | B3`) to `0x2f80` (`B1 | B2 | B3 | L7 | B3_EARLY | B3_BUFFERS`), the change was tested on the `wave2` branch tip `a39d830d43` (which carries `f5cda9f381`) across real Qualcomm Adreno (Turnip and proprietary stock) and ARM Mali (proprietary stock) hardware, plus the frame replay corpus:

### Frame corpus correctness gate (AYN Thor, Turnip)

- **11 of 12** gameplay frames from *Super Mario Odyssey* (SMO) and *Mario Kart 8 Deluxe* (MK8D) were **pixel-identical** across fresh processes.
- The 12th frame (`mk8d-b`, MK8D frame 5,820) is a known nondeterministic frame recorded in `corpus-thor.tsv` (differs by 8 pixels even against itself under identical rules).
- **0** writes through `VK_ATTACHMENT_STORE_OP_NONE`.
- **0** new `[RED]` errors.

### Live device performance, bandwidth, and power matrix

| Device / Driver | Smoke Job ID | Title | FPS | Latency / Power | Stored Bandwidth | Depth (`store / dont_care`) | Stencil (`store / dont_care`) |
|---|---|---|---|---|---|---|---|
| **Anbernic RG406V** (Mali-G57, stock `r40p0`) | `20261220-182751-375090-wave2-a39d830d43-rg406v` | *Super Mario Bros. Wonder* (SMBW) | **`26.83 -> 29.07 fps`** (`+2.24 fps` / `+8.3%`) | (GPU-bound; higher frame rate) | **`68.42 -> 52.87 MB/frame`** (`-22.7%`) | **`15/0 -> 6/9`** | **`15/0 -> 3/12`** |
| **AYN Thor** (Adreno 740, Turnip) | `20261220-183236-376559-wave2-a39d830d43-thor-turnip-pkg` | *Super Mario Odyssey* (SMO) | **`59.85 fps`** (60 Hz cap) | (locked) | **`275.75 -> 212.39 MB/frame`** (`-23.0%`) | **`21/0 -> 10/11`** | (not listed separately) |
| **AYN Thor** (Adreno 740, Turnip) | `20261220-183236-376559-wave2-a39d830d43-thor-turnip-pkg` | *Mario Kart 8 Deluxe* (MK8D) | **`59.81 fps`** (60 Hz cap) | Power **`5.502 -> 5.138 W`** (`-0.36 W`) | **`445.38 -> 285.89 MB/frame`** (`-35.8%`) | (reduced with `L7`) | (reduced with `L7`) |
| **AYN Thor** (Adreno 740, Qualcomm stock) | `20261220-183237-376577-wave2-a39d830d43-thor-qcom-pkg` | *Super Mario Odyssey* (SMO) | **`59.80 fps`** (60 Hz cap) | **`p95 19.38 -> 18.74 ms`** | **`277.32 -> 213.96 MB/frame`** (`-22.8%`) | (reduced with `L7`) | (reduced with `L7`) |

Key observations across the three drivers:

1. **Consistent 22.7% to 35.8% stored-bandwidth reduction:** Across Mali-G57 (`-22.7%`), Adreno 740 Turnip (`-23.0%` SMO, `-35.8%` MK8D), and Adreno 740 Qualcomm stock (`-22.8%` SMO), `L7` eliminated roughly one-fifth to one-third of all attachment writeback traffic per frame.
2. **Direct FPS win when GPU-bandwidth bound:** On the RG406V (Mali-G57 stock `r40p0`), SMBW is memory-bandwidth and GPU-time limited rather than capped at 60 fps. Cutting stored bandwidth from `68.42` to `52.87 MB/frame` immediately unlocked `+2.24 fps` (`+8.3%`), converting 9 of 15 depth stores and 12 of 15 stencil stores to `dont_care` / `NONE`.
3. **Power savings when VSync-capped:** On the AYN Thor (Adreno 740, Turnip), MK8D stayed locked at `59.81 fps` while dropping total system power by **`0.36 W`** (`5.502 -> 5.138 W`), a meaningful battery and thermal improvement on handheld devices.
4. **Tail-latency gain on Qualcomm proprietary driver:** On Qualcomm stock, SMO stayed at `59.80 fps` while tightening `p95` frame time from `19.38 ms` down to `18.74 ms` (`-0.64 ms`).

## End-to-end submission flow with `PN_RG_RULES_DEFAULT`

```text
  NVN Command Submission
       |
       +--> rt-rendergraph::lower::lower() scans records + shader usage bits
       |      - PN_RG_USE_WRITES      (writes memory / storage / atomics)
       |      - PN_RG_USE_READS       (reads images or textures pre-pixel)
       |      - PN_RG_USE_BUF_READS   (reads buffers only pre-pixel; quiet under B3_BUFFERS)
       |
       +--> B3_EARLY: if a memory-decided render condition appears, plan ahead
       |      treating every conditionally skipped draw as drawn (conservative)
       |
       +--> At pass begin:
       |      - L7 (pn_rg_plan_ds): decide depth storeOp and stencil storeOp
       |        independently (STORE vs STORE_OP_NONE)
       |      - B3 (pn_rg_plan_quiet): consume pending pass-end barrier narrowed
       |        to fragment stages when draws are quiet before pixel shader
       |
       +--> During pass:
       |      - B2: keep deferred inline UB updates across draw-induced pass splits
       |        unless overlap, transform feedback, mesh shaders, or non-pass GPU work
       |
       +--> At pass end:
              - B1: let the pass-end barrier also order the inline UB update copy
              - Leave end barrier pending for the next command (exec/gbar.rs)
```

### Aspect-level `L7` decision matrix

| Depth Written / Cleared in Pass | Stencil Written / Cleared in Pass | Depth `storeOp` | Stencil `storeOp` | Memory Writeback Saved |
|---:|---:|---|---|---|
| No | No | `STORE_OP_NONE` | `STORE_OP_NONE` | Full depth + stencil tile |
| Yes | No | `STORE_OP_STORE` | `STORE_OP_NONE` | Stencil tile (or metadata plane) |
| No | Yes | `STORE_OP_NONE` | `STORE_OP_STORE` | Depth tile (`4 B/px` typical) |
| Yes | Yes | `STORE_OP_STORE` | `STORE_OP_STORE` | None (both aspects preserved) |
| Uncertain / unknown | Uncertain / unknown | `STORE_OP_STORE` | `STORE_OP_STORE` | None (conservative fallback) |

## Architectural differences between TBDR GPU families

| GPU Family | On-Chip Memory | Why `L7` + `B3` Matter | Practical Effect Observed |
|---|---|---|---|
| **ARM Mali-G57 (`r40p0`, RG406V)** | Tile SRAM + AFBC | Strict per-tile writeback cost on LPDDR4X; high penalty for unnecessary depth/stencil resolves | SMBW `+2.24 fps` (`+8.3%`), stored `-22.7%`, depth `15/0 -> 6/9`, stencil `15/0 -> 3/12` |
| **Adreno 740 (Turnip, AYN Thor)** | GMEM + UBWC | Flexible binning (`SYS_MEM` vs `GMEM`); skipping dead stores keeps passes inside GMEM and lowers power | SMO stored `-23.0%` (`depth 21/0 -> 10/11`), MK8D stored `-35.8%`, power `-0.36 W` |
| **Adreno 740 (Qualcomm stock, AYN Thor)** | GMEM + UBWC | Proprietary driver schedules binning aggressively; eliminating dead writebacks cuts frame-time spikes | SMO `59.80 fps`, `p95 19.38 -> 18.74 ms`, stored `-22.8%` |

## Diagnosing and A/B testing rule masks

Developers testing a new GPU driver or diagnosing an unexpected attachment hazard can isolate individual bits using `DM_VK_RG_RULES`:

| Diagnostic Command Value | Hex | Meaning |
|---|---|---|
| `DM_VK_RG_RULES=-1` | (default) | Uses `PN_RG_RULES_DEFAULT` (`12160` / `0x2f80`) |
| `DM_VK_RG_RULES=0` | `0x0000` | Disables all render-graph optimization rules |
| `DM_VK_RG_RULES=896` | `0x0380` | Previous default (`B1 | B2 | B3`, without `L7`, `B3_EARLY`, `B3_BUFFERS`) |
| `DM_VK_RG_RULES=1920` | `0x0780` | Adds `L7` (`STORE_OP_NONE`) only on top of `B1 | B2 | B3` |
| `DM_VK_RG_RULES=12160` | `0x2f80` | Explicitly selects current `PN_RG_RULES_DEFAULT` |
| `DM_VK_RG_RULES=28544` | `0x6f80` | Current default plus opt-in `PN_RG_RULE_RT_SERIAL_KEEP` (`1 << 14`) |

When comparing depth/stencil `store / dont_care` counts on a new device:

- Run with `DM_VK_RG_SHADOW=1` only during correctness audits; planning adds **`0.2 to 0.5 ms`** of replay CPU per frame under `B1 | B2 | B3` (per `peanuts-docs/reference/env_switches.tsv`).
- Confirm zero validation errors regarding writes through `VK_ATTACHMENT_STORE_OP_NONE` (`VUID-vkCmdEndRendering-attachment-06171` / driver fault markers).
- Verify whether the driver supports `VK_EXT_load_store_op_none` or Vulkan 1.4 core promotion; dynamic rendering paths fall back cleanly to `STORE_OP_STORE` if unsupported.

## Safety invariants and non-regression guarantees

1. **No speculative discard on written aspects:** `L7` applies `STORE_OP_NONE` only when the render-graph scan proves zero writes to that exact aspect inside the pass. If any draw writes depth or clears stencil, only the unwritten aspect may use `STORE_OP_NONE`.
2. **Conservative uncertainty handling:** When render conditions, dynamic state, or indirect records prevent proving an aspect untouched, `rt-rendergraph` keeps `STORE_OP_STORE`.
3. **Compile-time constant lock:** `PN_RG_RULES_DEFAULT` (`0x2f80`) is checked by a `const _` assertion in [abi.rs](../../../../crates/rt-rendergraph/src/abi.rs) and mirrored in `engine/include/pn_rendergraph.h` via `cbindgen`. A mismatch between the literal and the intended bit union fails compilation immediately.
4. **Separate opt-in for experimental rules:** `PN_RG_RULE_RT_SERIAL_KEEP` (`1 << 14`) remains excluded from `PN_RG_RULES_DEFAULT` until explicitly promoted after multi-title validation (verified by unit test `assert_eq!(PN_RG_RULES_DEFAULT & PN_RG_RULE_RT_SERIAL_KEEP, 0)` in `abi.rs`).

## Related documentation

- [rt-serial-pass-keep.md](rt-serial-pass-keep.md): Opt-in ABI 1.9 render-target serial identity rule and retirement of 11 C helper/test files.
- [../thermals-and-efficiency.md](../thermals-and-efficiency.md): Handheld power budgets, thermal discipline, and DVFS pacing.
- [../validation/runtime-parts.md](../validation/runtime-parts.md): Earlier render-graph shadow and corpus validation ledger.
- [../validation/mali.md](../validation/mali.md): Physical ARM Mali device reports and baseline metrics.

## Authorship and attribution

- **Implementation:** `davdxpx` (`crates/rt-rendergraph/src/abi.rs`, `d01457b372`, `f5cda9f381`, and `engine/include/pn_rendergraph.h`).
- **Measured verification:** `davdxpx` (Anbernic RG406V Mali-G57 `r40p0`, AYN Thor Adreno 740 Turnip and Qualcomm stock, through `a39d830d43` and `005ea8a80e`).
- **License:** `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.
