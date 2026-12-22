# Clear-Only Barrier Transparency

Author: `davdxpx` (clean-room implementation in `rt-rendergraph` and `vka_gbar.c`).

Status: Rust state machine with target-disjointness guard, opt-in `DM_VK_RG_RULES` gate (`PN_RG_RULE_B3_CLEAR_ONLY = 1 << 18`, `262144`, default OFF in `-1`), C ABI 1.13 header, thin `vka_gbar.c` wrappers, and caller wiring in `vka.h`, `vka_draw.c`, and `vka_exec.c` are implemented and unit-tested. On-device `core-0.1.6` (`24ce8a91a1`) SMO ABBA verification completed on AYN Odin 3 (Turnip and Qualcomm Stock) and Google Pixel 10 (PowerVR); Mali hardware ABBA and titles with heavy interstitial partial clears remain pending.

## Problem and Motivation

Peanuts Native tracks two kinds of deferred barriers per Vulkan command buffer in `crates/rt-rendergraph/src/gbar.rs`:

1. Game barriers outside a draw pass (`DM_VK_BAR_NARROW`): when only compute dispatches and state changes were recorded since the last full barrier, an NVN barrier is held pending until the next command decides whether it can stay compute-to-compute (`Barrier::Narrow`), add indirect-command reads (`Barrier::Indirect`), or settle to every stage (`Barrier::Settle`).
2. Pass-end barriers under rule B3 (`DM_VK_RG_RULES`): a render pass's end barrier is held pending (`GameBarriers::end`) so that a following quiet draw pass (`Cmd::Begin { quiet: true }`) waits only with its fragment and attachment stages (`PN_RG_STAGE_3D_ONLY`), letting a tile-based GPU bin vertex work while prior passes finish. The deferred pre-fragment sources stay in `owed_end` until the next non-quiet command or pass end.

Previously, `vka_gbar.c` treated every `vkCmdBeginRendering`, `vkCmdBeginRenderPass`, `vkCmdClearColorImage`, and `vkCmdClearDepthStencilImage` call as `PN_RG_GBAR_C_BEGIN` or `PN_RG_GBAR_C_WORK`. On a command buffer that executes a pass containing only clears (no draws and no shader stages reading memory written by earlier pending dispatches or passes), that conservative classification caused two unnecessary costs:

- A pending game barrier between compute dispatches was prematurely promoted to `Barrier::Settle` (`ALL_COMMANDS` to `ALL_COMMANDS`), forcing the next dispatch to emit a full barrier or split a compute run in half.
- A pending rule B3 pass-end barrier was prematurely flushed as a full `STAGE_ALL` barrier, and `owed_end` was drained instead of staying deferred until the next real draw pass that reads attachment outputs or shader-written memory.

On tile-based deferred renderers (TBDR), unnecessary `ALL_COMMANDS` drains interrupt the overlap between tiling/binning (TA) and fragment shading (3D). Making proven disjoint clear-only passes transparent in the barrier tracker should preserve rule B3 pass-end overlap across interstitial `clear_rect` passes without introducing WAW or RAW hazards.

## Architecture and State Machine

`GameBarriers` maintains five orthogonal pieces of command-buffer state:

- `since`: `Nothing`, `Compute`, or `Other`, recording what ran since the last full or narrow barrier.
- `pending` and `bits`: whether a game barrier outside a pass is currently deferred, and the OR of its NVN order bits (such as `NVN_ORDER_INDIRECT_DATA`).
- `owed` and `owed_indirect`: whether a prior narrow compute barrier still owes a settle (or indirect-read coverage) to later non-compute work.
- `end`: an optional pending rule B3 pass-end `PnRgBarrier`.
- `owed_end`: pre-fragment source stages and accesses owed from an earlier narrowed quiet begin to the next pass end or non-quiet work.

`Cmd::ClearOnly` adds a pure pass-through transition in both `GameBarriers::cmd` and `GameBarriers::next`:

```mermaid
flowchart TD
    A["Command arrives at pn_rg_gbar_cmd"] --> B{"Command kind"}
    B -->|"Cmd::State"| S["Return None, keep all state"]
    B -->|"Cmd::ClearOnly"| C["Increment stats.clear_only<br/>Return None<br/>Keep since, pending, owed, bits, end, owed_end"]
    B -->|"Cmd::Begin { quiet: true }"| Q["If end pending: emit 3D-only barrier<br/>Move src into owed_end<br/>Set since = Other"]
    B -->|"Cmd::Begin { quiet: false } / Cmd::Work"| W["Flush end and owed_end to ALL_COMMANDS<br/>Settle pending or owed compute barrier<br/>Set since = Other"]
    B -->|"Cmd::Dispatch / DispatchIndirect"| D["Flush end and owed_end to ALL_COMMANDS<br/>Emit Narrow or Indirect if pending/owed<br/>Set since = Compute if Nothing"]
    B -->|"Cmd::Full"| F["Clear end, owed_end, pending, owed, bits<br/>Set since = Nothing"]
```

State preservation table for `Cmd::ClearOnly`:

| Field | Before `Cmd::ClearOnly` | After `Cmd::ClearOnly` |
| --- | --- | --- |
| `since` | `Nothing` / `Compute` / `Other` | Unchanged |
| `pending` | `false` / `true` | Unchanged |
| `bits` | Any NVN mask (e.g. `0x8`) | Unchanged |
| `owed` | `false` / `true` | Unchanged |
| `owed_indirect` | `false` / `true` | Unchanged |
| `end` | `None` / `Some(b)` | Unchanged |
| `owed_end` | `none()` / `b` | Unchanged |
| `stats.clear_only` | `N` | `N + 1` |
| Emitted barrier | n/a | `Barrier::None` / `None` |

### Why `Cmd::ClearOnly` Cannot Be Treated as `Cmd::State`

Although `Cmd::ClearOnly` has the same state-preservation transition as `Cmd::State`, giving it a distinct enum variant and C constant (`PN_RG_GBAR_C_CLEAR_ONLY = 8`) serves two engineering purposes:

1. **Observability:** `GameBarrierStats::clear_only` counts how many clear-only passes actually bypassed barrier settlement per frame, separating real clear-only transparency from ordinary dynamic-state calls in the 300-frame statistics line.
2. **Contract clarity:** callers explicitly assert that the pass contains no draws and no shader stages that consume pending writes. Keeping that invariant under its own variant prevents silent conflation with state-only calls during future refactors or exhaustive model checking.

## Rust and C ABI Boundary

All decision logic lives in `crates/rt-rendergraph/src/gbar.rs`. The checked-in header `engine/include/pn_rendergraph.h` is regenerated with `cbindgen` and verified by `crates/rt-rendergraph/tests/header.rs`.

Exported additions (ABI `1.13`):

- `PN_RG_RULE_B3_CLEAR_ONLY` (`1 << 18`, decimal `262144`) in `crates/rt-rendergraph/src/abi.rs` and `engine/include/pn_rendergraph.h`. Excluded from `PN_RG_RULES_DEFAULT` (`0x36f80` / `225152`) so default `-1` leaves clear-only barrier transparency disabled until dual-device ABBA proof. Pass `DM_VK_RG_RULES=487296` (`0x76f80` = `PN_RG_RULES_DEFAULT | PN_RG_RULE_B3_CLEAR_ONLY`) to opt in live alongside the default rule set.
- `Cmd::ClearOnly` in Rust (`crates/rt-rendergraph/src/gbar.rs`).
- `#define PN_RG_GBAR_C_CLEAR_ONLY 8` and `#define PN_RG_GBAR_MAX_TARGETS 16` in `engine/include/pn_rendergraph.h`.
- `PnRgGbarTarget` (`serial`, `addr_lo`, `addr_hi`) and pending target tracking fields (`pending_targets[PN_RG_GBAR_MAX_TARGETS]`, `pending_targets_n`, `pending_targets_overflow`) inside `PnRgGbar` (mirrored in `GameBarriers`).
- `pn_rg_gbar_pass_end_targets` (records written render-target serials and guest byte ranges `[addr_lo, addr_hi)` on a deferred rule B3 pass-end barrier when `PN_RG_RULE_B3_CLEAR_ONLY` is enabled; when disabled, skips target tracking and conservatively marks `pending_targets_overflow = true`, matching `pn_rg_gbar_pass_end`; when enabled, `targets == NULL` or exceeding 16 distinct targets marks overflow, while a non-null pointer with `ntargets == 0` represents a zero-attachment pass without overflow).
- `pn_rg_gbar_clear_end` (dedicated post-`clear_rect` attachment barrier helper for `vka_clear_outside`: defers and tracks `target` only when `scoped`, `PN_RG_RULE_B3_END_NARROW`, and `PN_RG_RULE_B3_CLEAR_ONLY` are all enabled; when `PN_RG_RULE_B3_CLEAR_ONLY` is off, returns `true` so the caller emits `vka_barrier_stages` immediately, matching prior default behavior).
- `pn_rg_gbar_can_clear_only` (takes `rules` and returns `false` immediately unless `PN_RG_RULE_B3_CLEAR_ONLY` is enabled; otherwise returns `true` only when a rule B3 pass-end barrier is pending, neither `pending` nor `owed` compute barriers are active, `owed_end.src_stage == 0`, `!pending_targets_overflow`, the candidate target has a valid serial and non-empty guest byte range `addr_lo < addr_hi`, and the candidate is strictly disjoint in both serial and `[addr_lo, addr_hi)` from every tracked pending target).
- `uint64_t clear_only;` appended at the end of `PnRgGbarStats` (and mirrored in `GameBarrierStats`).
- `pn_rg_gbar_stats_line` appends `; clear-only transparent {:.1}` only when `clear_only` delta is non-zero, keeping existing log lines byte-identical when no clear-only pass is recorded.

The thin C hook in `engine/gfx/vk_android/vka_gbar.c` exposes a one-shot atomic setter plus target-aware wrappers declared in `engine/gfx/vk_android/vka.h`:

```c
static _Atomic int g_clear_only;

void vka_gbar_clear_only(int on) {
    atomic_store_explicit(&g_clear_only, on ? 1 : 0, memory_order_relaxed);
}
```

`vka_gbar_try_clear_only(VkCommandBuffer cb, const vka_img *im)` reads the live `DM_VK_RG_RULES` control via `GBAR_LIVE_I32(rg_rules, -1)` (zero `getenv`), short-circuits immediately when `PN_RG_RULE_B3_CLEAR_ONLY` is off, and otherwise converts `im` via `gbar_target(im)` (requiring a non-zero `serial`, non-null `mem`, non-zero `L.size`, no virtual pool `vpool`, no level parent `par`, no imported `gl_ahb`, no zero-shared `m.z` or family-aliased `m.fam` `VkDeviceMemory`, and overflow-checked `lo + L.size > lo`) and arms `vka_gbar_clear_only(1)` only when `pn_rg_gbar_can_clear_only(&G, &t, rules)` returns `true` (checked zero-copy directly against `PnRgGbar`). `vka_gbar_pass_end_imgs(...)` short-circuits target copying when `PN_RG_RULE_B3_CLEAR_ONLY` is off and otherwise forwards up to `PN_RG_GBAR_MAX_TARGETS` attachment images to `pn_rg_gbar_pass_end_targets(...)` (passing `NULL` when `!ims`, `n < 0`, or `n > PN_RG_GBAR_MAX_TARGETS` so Rust conservatively sets overflow). `vka_gbar_clear_end(...)` reads `GBAR_LIVE_I32(rg_rules, -1)` and calls `pn_rg_gbar_clear_end(...)`, emitting `vka_barrier_stages(...)` whenever `!ours` or Rust returns `true`.

Inside `pre(VkCommandBuffer cb, int kind)`:

```c
if (kind == PN_RG_GBAR_C_BEGIN) {
    if (atomic_exchange_explicit(&g_clear_only, 0, memory_order_relaxed))
        kind = PN_RG_GBAR_C_CLEAR_ONLY;
    else if (vka_rg_quiet())
        kind = PN_RG_GBAR_C_BEGIN_QUIET;
}
```

`vka_gbar_cb(VkCommandBuffer cb)` resets `g_clear_only` to `0` on every command-buffer switch so a pending hint can never leak across submissions or command-buffer parts. Because `atomic_exchange_explicit` consumes the flag on the very next pass begin, a caller that forgets to clear it cannot accidentally suppress barriers on subsequent draw passes.

### Caller Hookup in `vka_draw.c` and `vka_exec.c`

1. `engine/gfx/vk_android/vka.h` declares `vka_gbar_clear_only`, `vka_gbar_try_clear_only`, `vka_gbar_pass_end_imgs`, and `vka_gbar_clear_end` beside `vka_gbar_pass_end`.
2. `engine/gfx/vk_android/vka_draw.c` stores the open render pass's depth/stencil attachment in `R.dim` (zeroed by `memset(&R, 0, sizeof R)` in `rp_begin` and assigned where `s_im[8] = im`), and latches `R.sread` in `draw_body` via `draw_reads_img(sh, d)` whenever any active shader stage fails its resource walk, reads bindless texture pools (`VKA_POOL_READS`), or accesses textures, storage images, texel buffers, or raw global memory (`VKA_R_TEX`, `VKA_R_IMG`, `VKA_R_TBUF`, `VKA_R_GMEM_MAP`, `VKA_R_GMEM_LOG`). Latching `R.sread` per pass regardless of live switch changes keeps mid-pass `DM_VK_RG_RULES` toggling safe. In `rp_end`, if `R.sread || R.nbc` is set (preventing WAR races on textures sampled by the pass and defending against `bcrt`/`zrt` shadow passes), it passes `NULL, 0` to `vka_gbar_pass_end_imgs(...)` so Rust marks `pending_targets_overflow = true`; otherwise it gathers `R.cim[0..R.nci-1]` plus `R.dim` (when non-null) and forwards them to `vka_gbar_pass_end_imgs(...)`, which only copies targets when `PN_RG_RULE_B3_CLEAR_ONLY` is enabled.
3. `engine/gfx/vk_android/vka_exec.c` calls `vka_gbar_try_clear_only(g_cb, im)` in `clear_rect` immediately before `vk.vkCmdBeginRendering(g_cb, &ri)` (after all early returns), and returns `1` only when a render pass was actually recorded (`0` on early return). Both `vka_clear_outside` and `clear_tex` invoke `clear_rect` for partial clears (`clear_tex` follows with an unconditional `vka_barrier(g_cb)`). In both `!whole` branches of `vka_clear_outside`, `vka_gbar_clear_end(g_cb, ..., im)` is called only when `clear_rect` returned `1` (avoiding phantom deferred pass-end barriers on early return): under default `-1` it emits `vka_barrier_stages` immediately, while under `PN_RG_RULE_B3_CLEAR_ONLY` (`DM_VK_RG_RULES=487296`) it lets chained disjoint `clear_rect` passes union their attachment barriers and append their cleared target into `pending_targets`. Whole-image `vkCmdClearColorImage` and `vkCmdClearDepthStencilImage` transfer barriers remain unchanged.
4. `g_vkCmdClearColorImage` and `g_vkCmdClearDepthStencilImage` remain classified as `PN_RG_GBAR_C_WORK` inside `vka_gbar.c` because those entry points can run immediately after a compute dispatch writing the same image.

### Interaction with Command Encoding and Rule B3

When `vka_enc_install` and `vka_gbar_install` are stacked, `vka_gbar.c` sits on top of the command encoder (`vka_enc.c`) and intercepts calls on the replay thread before they enter the ring buffer. `g_clear_only` is read and cleared synchronously on the replay thread inside `pre()`, so no encoder-thread synchronization is needed.

If rule B3 leaves a pass-end barrier pending (`end_pending == true`), followed by a clear-only pass (`PN_RG_GBAR_C_CLEAR_ONLY`), followed by a quiet draw pass (`PN_RG_GBAR_C_BEGIN_QUIET`), the clear-only pass emits no barrier and leaves `end_pending` intact; the quiet draw pass then receives the `PN_RG_STAGE_3D_ONLY` barrier and moves the pre-fragment source stages into `owed_end`. If the clear-only pass is instead followed by a non-quiet draw pass, a dispatch, or command-buffer end (`vka_gbar_settle`), the pending barrier settles to `STAGE_ALL` as usual.

## Multi-GPU Matrix

The barrier tracker itself is hardware-independent; expected behavior per backend with the clear-only caller hookup active is summarized below (all unmeasured on real hardware and stated as expectations with "should"):

| Backend / Architecture | Expected Behavior | Caveat / Risk |
| --- | --- | --- |
| Arm Mali Stock (TBDR) | Should avoid unnecessary TA/3D drains between render passes separated by an independent clear-only pass. | A wrongly marked clear targeting an image written by a pending pass would corrupt tile memory (WAW). |
| Arm Mali PanVK (TBDR) | Should preserve rule B3 overlap and compute-to-compute narrowing across clear-only passes. | Same WAW hazard rule applies; only mark passes proven independent of pending writes. |
| Qualcomm Adreno Turnip (TBDR / GMEM) | Should keep compute emitter runs narrowed (`Barrier::Narrow`) and avoid breaking binning overlap around clear-only passes. | Indirect dispatches still keep `NVN_ORDER_INDIRECT_DATA` in `bits`; Turnip requires the indirect-read barrier on the next indirect dispatch, which `Cmd::ClearOnly` preserves. |
| Qualcomm Adreno Stock (TBDR / GMEM) | Should reduce redundant `ALL_COMMANDS` flushes when rule B3 and `DM_VK_BAR_NARROW` are active. | Driver compiler/scheduler quirks mean on-device ABBA timing is required before claiming throughput gains. |
| Imagination PowerVR (TBDR) | Should avoid extra firmware sync fences across interstitial clear-only passes. | Needs validation that dynamic-rendering clear-only passes do not implicitly depend on prior pending compute writes. |
| Desktop / Immediate-Mode (RADV, NVK, etc.) | Should be functionally transparent and slightly lower CPU barrier-recording overhead. | Smaller GPU-side gain than on TBDR because immediate-mode GPUs do not flush tile buffers on `ALL_COMMANDS`. |

## Safety and Failure Modes

1. **Write-after-write (WAW) hazard on cleared target:** if a caller marks a pass as clear-only when the attachment being cleared was just written by a still-pending compute dispatch or pending pass-end barrier, skipping the barrier can allow the clear to execute before the prior write finishes, leaving stale pixels after the clear. Mitigation: callers must only call `vka_gbar_clear_only(1)` when the target is known disjoint from pending unordered writes, or after issuing an explicit targeted image barrier.
2. **Stale one-shot flag:** if a caller calls `vka_gbar_clear_only(1)` and returns early before calling `vkCmdBeginRendering` (for example on a failed `vka_view`), the flag remains set. Mitigation: `vka_gbar_cb` resets `g_clear_only` at every command-buffer switch, and caller sites (`clear_rect` via `vka_gbar_try_clear_only`) mark the flag only after all early-return checks immediately before `vkCmdBeginRendering`.
3. **Wrong command buffer:** if `vkCmdBeginRendering` is called on a command buffer other than `g_tcb`, `pre()` returns early without consuming `g_clear_only`. Mitigation: only the replay thread marks `g_clear_only` right before issuing a command on `g_cb` (which equals `g_tcb`).
4. **Cross-pass owed barrier loss:** verified by unit tests that `Cmd::ClearOnly` never clears `owed`, `owed_indirect`, `bits`, `end`, or `owed_end`. The next real work command or `vka_gbar_settle` at command-buffer end still delivers the full barrier.
5. **Log format regression:** when `clear_only == 0`, `stats_line` emits the exact historical format string without the new suffix, so existing log parsers and tests remain unaffected.

### Interaction with Render Graph Shadow and Diagnostics

Because `Cmd::ClearOnly` executes strictly inside `gbar.rs` (command-buffer barrier coalescing), it does not alter the submission skeleton plan, watch sets, or render-target load/store decisions made in `plan.rs` and `graph.rs`. Diagnostics in `stats_line` report the per-frame count of transparent clear-only passes only once non-zero:

```text
game barriers outside a draw pass per frame: ...; clear-only transparent 2.0
```

When debugging a suspected ordering issue on device, disabling `DM_VK_BAR_NARROW=0` and clearing rule B3 (`DM_VK_RG_RULES=0`) bypasses deferred game barriers and pending pass-end barriers entirely, forcing immediate full barriers regardless of `Cmd::ClearOnly`.

## Step-by-Step Command Buffer Trace

Consider a typical mobile frame sequence containing a compute particle emitter run, a deferred render-pass end, an interstitial clear-only pass for a shadow or scratch target, and a quiet geometry pass:

| Step | Replay Call | `Cmd` | State Before (`since`, `pending`, `end`, `owed_end`) | Emitted Barrier | State After |
| --- | --- | --- | --- | --- | --- |
| 1 | Initial full barrier | `Full` | `(Other, false, None, none)` | (caller full) | `(Nothing, false, None, none)` |
| 2 | `vkCmdDispatch` (emitter 1) | `Dispatch` | `(Nothing, false, None, none)` | `None` | `(Compute, false, None, none)` |
| 3 | `OP_BARRIER` (`INDIRECT_DATA`) | `game(0x8, true)` | `(Compute, false, None, none)` | deferred | `(Compute, true/0x8, None, none)` |
| 4 | Clear-only pass (disjoint target) | `ClearOnly` | `(Compute, true/0x8, None, none)` | `None` | `(Compute, true/0x8, None, none)` |
| 5 | `vkCmdDispatch` (emitter 2) | `Dispatch` | `(Compute, true/0x8, None, none)` | `Narrow { indirect: true }` | `(Compute, false, None, none)` with `owed = true, owed_ind = true` |
| 6 | Clear-only pass (disjoint target) | `ClearOnly` | `(Compute, false, None, none)`, `owed = true` | `None` | `(Compute, false, None, none)`, `owed = true` |
| 7 | `vkCmdBeginRendering` (non-quiet) | `Begin { quiet: false }` | `(Compute, false, None, none)`, `owed = true` | `Settle` (`COMPUTE -> ALL`) | `(Other, false, None, none)` |
| 8 | `rp_end` (color + depth, no shader writes) | `pass_end(e, true)` | `(Other, false, None, none)` | deferred | `(Other, false, Some(e), none)` |
| 9 | Clear-only pass (disjoint target) | `ClearOnly` | `(Other, false, Some(e), none)` | `None` | `(Other, false, Some(e), none)` |
| 10 | `vkCmdBeginRendering` (quiet) | `Begin { quiet: true }` | `(Other, false, Some(e), none)` | `e.src -> 3D_ONLY` | `(Other, false, None, e.src)` |
| 11 | Clear-only pass (disjoint target) | `ClearOnly` | `(Other, false, None, e.src)` | `None` | `(Other, false, None, e.src)` |
| 12 | `vka_gbar_settle` (end of part) | `Work` | `(Other, false, None, e.src)` | `e.src -> ALL` | `(Other, false, None, none)` |

Without `Cmd::ClearOnly`, step 4 would have prematurely flushed the pending compute barrier to `ALL_COMMANDS`, step 6 would have settled `owed` before the draw pass, step 9 would have eliminated the rule B3 overlap at step 10, and step 11 would have drained `owed_end` ahead of step 12.

## Edge Cases and Design Rationale

1. **Indirect-command data bits:** when `game(NVN_ORDER_INDIRECT_DATA, true)` leaves `bits = 0x8` pending, a subsequent `ClearOnly` preserves `bits` intact. When the next `Dispatch` arrives, it still emits `Barrier::Narrow { indirect: true }` (`COMPUTE_SHADER | DRAW_INDIRECT`).
2. **Command-buffer boundaries:** when a submission splits into multiple Vulkan command buffers, `vka_gbar_settle` calls `pre(cb, PN_RG_GBAR_C_WORK)`, which flushes both pending game barriers and pending/owed pass-end barriers regardless of earlier `ClearOnly` passes. `vka_gbar_cb` then clears `g_clear_only` before recording begins on the next command buffer.
3. **Pass-end barriers after shader writes:** rule B3 never defers a pass-end barrier whose `src_stage` contains `STAGE_ALL` or `PN_RG_STAGE_ALL_GRAPHICS`. A `ClearOnly` pass after such a pass simply observes `end == None` and returns `None` without affecting `since`.
4. **Disabled narrow path (`DM_VK_BAR_NARROW=0`):** `game()` returns `false` and the caller emits a full barrier immediately. Even if `Cmd::ClearOnly` appears afterward, no deferred barrier exists to suppress, so behavior stays strictly conservative.
5. **Counters across `reset()`:** consistent with all other fields in `GameBarrierStats`, `stats.clear_only` persists across `pn_rg_gbar_reset` so the 300-frame summary reflects the full interval.
6. **Zero overhead when unused:** when no caller invokes `vka_gbar_clear_only(1)`, `atomic_exchange_explicit` is only reached on `PN_RG_GBAR_C_BEGIN` (once per render pass, not per draw) and returns `0`, keeping the fast path identical to the prior implementation.

## Relationship to Existing Barrier Controls

| Control / Rule | Interaction with `Cmd::ClearOnly` |
| --- | --- |
| `DM_VK_BAR_NARROW` | When `1`, pending compute barriers survive `ClearOnly`. When `0`, game barriers are emitted immediately as full barriers. |
| `DM_VK_BAR_SCOPED` | Governs host barrier classification (`HostBarrier::classify`) and whether rule B3 defers pass-end barriers. `ClearOnly` never invokes `HostBarrier::classify`. |
| `DM_VK_RG_RULES` (rule B3 + `PN_RG_RULE_B3_CLEAR_ONLY`) | Clear-only transparency is opt-in via bit `1 << 18` (`262144`, e.g. `DM_VK_RG_RULES=487296` = `0x76f80`) and off in default `-1`. When enabled alongside B3 (`512`) and `DM_VK_BAR_SCOPED`, pending pass-end barriers survive disjoint `clear_rect` passes and post-clear barriers defer via `pn_rg_gbar_clear_end`. When off, `pn_rg_gbar_can_clear_only` returns `false` and `pn_rg_gbar_clear_end` emits immediately. |
| `vka_gbar_settle` | Always passes `PN_RG_GBAR_C_WORK`, so any state preserved across `ClearOnly` is flushed before `vkEndCommandBuffer`. |

## Verification and Tests

Unit tests live in `crates/rt-rendergraph/src/gbar.rs`:

- `clear_only_preserves_pending_pass_end_and_narrows_quiet_draw`: verifies `draw -> pass_end (deferred) -> clear-only -> quiet draw` emits `PN_RG_STAGE_3D_ONLY`, preserves `src_stage`, moves sources into `owed_end`, and increments `stats.pass_narrow` and `stats.clear_only`.
- `multiple_clear_only_passes_keep_game_barriers_pending_until_real_work`: verifies `dispatch -> game barrier (NVN_ORDER_INDIRECT_DATA) -> 4x clear-only -> dispatch` emits `Barrier::Narrow { indirect: true }`, then `2x clear-only -> work` settles `owed` exactly once.
- `clear_only_leaves_all_since_states_and_owed_pass_end_intact`: verifies `Since::Nothing`, `Since::Compute`, `Since::Other`, and `owed_end` survive `Cmd::ClearOnly` untouched and settle properly at the next real work command.
- `clear_only_c_abi_matches_and_reports_stats`: drives `pn_rg_gbar_reset`, `pn_rg_gbar_game`, `pn_rg_gbar_cmd(..., PN_RG_GBAR_C_CLEAR_ONLY, ...)`, `pn_rg_gbar_pass_end`, and `pn_rg_gbar_stats_line`, confirming exact C ABI parity and suffix formatting.
- `can_clear_only_disjoint_target_preserves_end_and_unions`, `can_clear_only_rejects_overlapping_serial_or_guest_range`, `can_clear_only_rejects_unranged_zero_serial_and_legacy_pass_end`, `can_clear_only_rejects_pending_or_owed_compute_and_owed_end`, `can_clear_only_handles_overflow_and_deduplication`, `chained_disjoint_clear_only_passes_track_all_targets_and_narrow_quiet_draw`, `pass_end_targets_and_can_clear_only_c_abi_roundtrip_and_null_safety`, and `clear_end_c_abi_respects_b3_clear_only_gate_and_unions`: verify target-disjointness safety, overflow handling, chained clear-only unioning, default-off `PN_RG_RULE_B3_CLEAR_ONLY` gating, live toggle flushing, and C ABI null safety.
- Existing exhaustive checks (`every_sequence_of_up_to_seven_commands_keeps_nvns_order` and `every_short_sequence_of_passes_orders_each_pass_before_its_readers`) continue to pass.
- `crates/rt-rendergraph/tests/header.rs` (`checked_in_header_matches_cbindgen`) confirms `engine/include/pn_rendergraph.h` matches `cbindgen` output byte-for-byte.

### Commands Executed

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-rendergraph --locked --offline
cargo clippy --manifest-path crates/Cargo.toml -p rt-rendergraph --all-targets -- -D warnings
cargo fmt --manifest-path crates/Cargo.toml -p rt-rendergraph -- --check
```

### Device Verification (`core-0.1.6`, `24ce8a91a1`)

Measured on 2026-12-21 with `DM_VK_RG_RULES=225152` (`0x36f80`, default) vs `487296` (`0x76f80`, default plus `PN_RG_RULE_B3_CLEAR_ONLY`) on *Super Mario Odyssey* (`0100000000010000`):

- **AYN Odin 3 (`Turnip_Gen8_V39-patched`, ABBA, 110 s):** `PASS` (`0/0/0` faults), `60.74 -> 60.755 fps`, `p95 16.705 -> 16.66 ms`, `p99 16.91 -> 16.815 ms`, replay `4.375 -> 4.35 ms`, GPU p50 `6.375 -> 5.575 ms` (`-12.5%`), passes/barriers/quiet begins flat (`120 / 87 / 38.7` per frame), `0` new `[RED]`, spotless visuals.
- **AYN Odin 3 (Qualcomm Stock `system`, ABBA, 110 s):** `PASS` (`0` device/game faults), `60.25 -> 59.8 fps` (`59.8` on runs 3 to 5, `60.7` on run 2), `p95 16.79 -> 16.885 ms`, `p99 16.935 -> 17.01 ms`, replay `9.5 -> 9.5 ms`, GPU p50 `6.0 -> 6.025 ms`, passes/barriers flat (`120 / 87`), `0` new `[RED]`.
- **Google Pixel 10 (PowerVR `DXT-48-1536 MC1`, ABBA, 125 s):** runs 2 to 4 completed cleanly (`35.98 -> 36.26 to 36.54 fps`, `p95 33.49 -> 32.48 to 33.42 ms`, `p99 39.1 -> 36.85 to 37.46 ms`, replay `14.75 -> 14.675 ms`, GPU p50 `17.95 -> 17.95 ms`, passes/barriers `114/85.5 -> 114.25/85.25`, quiet begins `40.3 to 40.6` vs `40.3 to 40.7/f`, `0` new `[RED]`). Run 5 (baseline `225152`) hit an intermittent `SIGBUS (BUS_ADRALN)` at `pc=0x1 lr=main+0x749060` in guest thread `0x1018 'InitSystem'` right after prewarm completed (unrelated to the candidate rule).

### Still Pending Before Default Promotion

- On-device validation on real ARM Mali hardware and on titles with frequent interstitial partial clears should confirm rule B3 overlap gains before considering `PN_RG_RULE_B3_CLEAR_ONLY` for default `-1`.

## Author

Implementation, C ABI binding, tests, and documentation: `davdxpx` (`GPL-3.0-only`).
