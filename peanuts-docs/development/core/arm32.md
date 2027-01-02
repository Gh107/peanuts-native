# The AArch32 engine: design of the translator

Some Switch games are 32-bit: their code is AArch32 (A32 and T32, with VFP and Advanced SIMD). Native execution
needs that code as AArch64, so the AArch32 engine translates it ahead of time, at Prepare, and runs the translation
on the phone's own CPU (issue #3984). This page is the contract the translator, the interpreter and the runtime share.
The code cites it by section, as `arm32.md §4.6`.

The first slice is two crates and their tests:

- `crates/arm32-core` (layer `base`): the guest's ISA types and `GuestState`, the decoder, the block IR with its
  lowering and interpreter, software floating point, the NEON evaluator, the artifact reader and its hash table, and
  the AArch64 entry trampoline, exit routine and dispatcher.
- `crates/arm32-xlate` (layer `build`): entry discovery, dead-flag elimination, the AArch64 emitter, code generation
  and the artifact writer, with the differential tests that hold them to an oracle.

The slice lands in four pull requests: the first holds the ISA types, `GuestState` and the decoder, and the IR, the
interpreter, the translator and the differential tests come with the other three.

Nothing loads a 32-bit game yet. The runtime crate (`rt-arm32`, layer `backend`, linked into `rt-host`), the fault
handler, the guest layout planner and the Prepare entry point come in later slices; where this page describes their
part of the contract, it says so.

- **Versions.** `XLATE_ABI = 1` covers §2, §3, §5 and the exit protocol. `ARTIFACT_FORMAT = 1` covers §6.
  `XLATE_REVISION` (`arm32-core/src/format.rs`) changes with any change to translated output. A change to an offset,
  register or record layout on this page bumps the matching number, and this page changes with it.
- **Byte order.** Every multi-byte value in guest state and in the artifact is little-endian.
- **Not checked yet** marks a statement no test has settled.

## 1. Crates and API

### 1.1 Layers

`scripts/check_crate_layers.py` places the crates ([README.md](README.md#crate-layers)):

| Crate | Layer | Workspace dependencies | Used by |
|---|---|---|---|
| `arm32-core` | `base` | none (external: `sha2`) | `arm32-xlate`, by the build layer's one-name exception for it; `rt-arm32` later |
| `arm32-xlate` | `build` | `arm32-core` | the Prepare entry point later (`android-pack-jni`, `peanuts-pack`) |
| `rt-arm32` (later) | `backend` | `arm32-core`; runtime crates such as `rt-horizon` and `rt-memory` | `rt-host`, as an `rlib` |

The decoder, the lowering, the IR, the interpreter, `GuestState` and the artifact reader exist once, in `arm32-core`,
for both Prepare and the runtime. Errors are hand-written enums that implement `Display` and `std::error::Error`.

### 1.2 Files

| File | Purpose |
|---|---|
| `arm32-core/src/isa.rs` | `Reg`, `Cond`, `ShiftKind`, `ExecState`, `ItState` |
| `arm32-core/src/decode/{mod,a32,t32,vfp,neon}.rs` | One `DecodedInsn` for A32 and T32, from hand-written tables (§8) |
| `arm32-core/src/state.rs` | `GuestState` (§2), its offset constants and `const` checks, `HaltReason` |
| `arm32-core/src/block.rs` | Block building from one entry key: decode and lower until a terminator or the length limit (§4.8) |
| `arm32-core/src/ir.rs` | The IR types and its verifier (§4) |
| `arm32-core/src/lower.rs` | `DecodedInsn` to IR |
| `arm32-core/src/interp.rs` | The shared IR interpreter (§4.9) |
| `arm32-core/src/fp.rs`, `neon.rs` | ARM floating point in software, and the Advanced SIMD evaluator (§4.6) |
| `arm32-core/src/format.rs` | Artifact records and reader (§6), and `build_hash_table` (§5.1); no writer |
| `arm32-core/src/trampoline.rs` | Entry, exit routine and dispatcher (§3.2 to §3.4, §5.3) in `global_asm!`, built only for `aarch64` |
| `arm32-xlate/src/discover.rs` | Entry discovery (§4.8 seeds and traversal) |
| `arm32-xlate/src/opt.rs` | Dead-flag elimination (§4.4) |
| `arm32-xlate/src/emit_a64.rs` | The AArch64 emitter, with branch relaxation and veneer islands (§6.3) |
| `arm32-xlate/src/codegen.rs`, `codegen_neon.rs` | IR to AArch64 |
| `arm32-xlate/src/dispatch.rs` | The exit, poll, return-ring and HLE stub sequences (§3.3, §3.5, §5.2, §6.6) |
| `arm32-xlate/src/artifact.rs` | The artifact writer (§6) |
| `arm32-xlate/tests/difftest/` | The differential tests (§7); `a64_runner.rs` enters code through `arm32_core::trampoline` |

The differential test runner and the runtime use the same trampoline and dispatcher.

### 1.3 Public API

```rust
// arm32-core
pub fn decode_a32(word: u32, addr: u32) -> DecodedInsn;
pub fn decode_t32(hw0: u16, hw1: u16, addr: u32, it: ItState) -> DecodedInsn;
pub mod block { pub fn build_block(code: &dyn CodeSource, entry: Key, entry_it: ItState, max_insns: u32,
                                   stop_at: &dyn Fn(Key) -> bool) -> Result<BuiltBlock, BlockError>; }
pub mod interp { pub fn run(state: &mut GuestState, mem: &mut dyn GuestMemory, code: &dyn CodeSource,
                            budget: u32) -> HaltReason; }
pub mod format { impl ArtifactView<'_> { pub fn parse(bytes: &[u8]) -> Result<ArtifactView<'_>, FormatError>; }
                 pub fn build_hash_table(entries: &[EntryRecord], code_base: u64)
                     -> Result<(Vec<HashSlot>, u32), HashTableError>; }
#[cfg(target_arch = "aarch64")]
pub mod trampoline { pub unsafe fn enter(ctx: &mut GuestState) -> HaltReason;
                     pub unsafe fn enter_raw(ctx: *mut GuestState) -> HaltReason;
                     pub fn dispatcher_addr() -> u64; pub fn exit_stub_addr() -> u64; pub fn restore_stub_addr() -> u64; }

// arm32-xlate
pub mod discover { pub fn discover(modules: &[Image<'_>], seeds: &[Seed], opts: &DiscoverOptions) -> Discovery;
                   impl Discovery { pub fn build(&self, modules: &[Image<'_>], key: Key)
                                        -> Result<BuiltBlock, BlockError>; } }
pub mod opt { pub fn optimize_built(b: &mut BuiltBlock) -> OptStats; }
pub mod codegen { pub fn translate(modules: &[Image<'_>], discovery: &Discovery, hles: &[(Key, u32)],
                                   opts: &TranslateOptions) -> Result<CompiledCode, CodegenError>;
                  pub fn translate_blocks(blocks: &BTreeMap<Key, BuiltBlock>, hles: &[(Key, u32)])
                      -> Result<CompiledCode, CodegenError>; }
pub mod artifact { pub fn write_artifact(input: &ArtifactInput<'_>) -> Vec<u8>; }
```

A translation runs those four steps in order: discovery from the caller's seeds, dead-flag elimination per block, code
generation for every block and HLE stub, then the artifact. Discovery keeps only the entries and each block's span;
`translate` builds each block again from the final entries, optimises and translates it, and drops it, so one block's IR
is in memory at a time. `translate_blocks` takes blocks built beforehand, for tests that change them by hand. Reading
the seeds and HLE symbols from the modules (§4.8, §6.6), NSO decompression and the guest layout (§6.4) belong to the
caller, which comes in a later slice.

## 2. Guest state

One `GuestState` per guest thread, 0x200 bytes, 64-byte aligned. Offsets 0x000 to 0x17F hold architectural state,
and 0x180 to 0x1FF hold runtime pointers, which the trampoline loads into registers (§3).

```rust
#[repr(C, align(64))]
pub struct GuestState {
    // ---- architectural (0x000..0x180) ----
    pub r: [u32; 16],        // 0x000 r0..r15. r[15] = address of the next instruction to execute (no +8/+4, no T bit)
    pub nzcv: u32,           // 0x040 bits 31:28 = N,Z,C,V (host PSTATE layout); all other bits 0
    pub qge: u32,            // 0x044 bit 27 = Q (sticky), bits 19:16 = GE[3:0]; all other bits 0
    pub fpscr: u32,          // 0x048 guest FPSCR, masked by FPSCR_MASK (§4.6); complete at every halt
    pub fpexc: u32,          // 0x04C ThreadContext field only; PL0 cannot access FPEXC (VMRS/VMSR FPEXC: Undefined halt)
    pub tpidrurw: u32,       // 0x050 CP15 c13,c0,2 (read/write at PL0)
    pub tpidruro: u32,       // 0x054 CP15 c13,c0,3 (read-only at PL0; Horizon TLS pointer)
    pub thumb: u8,           // 0x058 0 = A32, 1 = T32
    pub it_state: u8,        // 0x059 ITSTATE[7:0] for the instruction at r[15]; 0 outside an IT block
    pub excl_valid: u8,      // 0x05A interpreter monitor: 1 = open
    pub excl_size: u8,       // 0x05B 1, 2, 4 or 8
    pub excl_addr: u32,      // 0x05C
    pub excl_val: u64,       // 0x060 value read by LDREX* (interpreter only, §4.5)
    pub halt_reason: u32,    // 0x068 HaltReason (§2.2)
    pub halt_info: u32,      // 0x06C meaning depends on halt_reason
    pub _arch_rsvd: [u8; 16],// 0x070 zero
    pub v: [[u64; 2]; 16],   // 0x080 q0..q15: v[i][0] = d(2i), v[i][1] = d(2i+1)
    // ---- runtime (0x180..0x200) ----
    pub guest_base: u64,     // 0x180 host address of guest address 0           (x28)
    pub hash_table: u64,     // 0x188 indirect-branch table (§5.1)              (x20)
    pub ring: u64,           // 0x190 this thread's return ring (§5.2)          (x22)
    pub dispatcher: u64,     // 0x198 dispatcher entry (§5.3)                   (x27)
    pub exit_stub: u64,      // 0x1A0 trampoline exit routine (§3.4)
    pub hash_shift: u32,     // 0x1A8 32 - log2(table slots)
    pub ring_index: u32,     // 0x1AC saved w23 (§5.2)
    pub halt_req: u32,       // 0x1B0 nonzero = stop at the next poll point (§3.5); written by other threads
    pub _rt_pad: u32,        // 0x1B4 zero
    pub cnt_scale: u64,      // 0x1B8 guest ticks per host tick, unsigned 32.32 fixed point (§4.7)
    pub cnt_offset: u64,     // 0x1C0 subtracted after scaling (§4.7)
    pub host_sp: u64,        // 0x1C8 saved by the trampoline
    pub host_fpcr: u64,      // 0x1D0 saved by the trampoline
    pub _rt_rsvd: [u8; 40],  // 0x1D8 zero
}
```

`state.rs` checks the size and every offset at compile time.

### 2.1 Register views

| Guest view | Storage |
|---|---|
| `q(i)`, i = 0..15 | `v[i]`, all 16 bytes |
| `d(n)`, n = 0..31 | `v[n/2][n%2]` |
| `s(n)`, n = 0..31 | 32-bit lane `n%4` of `v[n/4]` (bytes `(n%4)*4..+4`) |
| CPSR as reported | `nzcv \| qge \| (thumb << 5) \| IT bits from it_state (ITSTATE[1:0] to bits 26:25, ITSTATE[7:2] to bits 15:10) \| 0x10` (USR mode) |

### 2.2 `HaltReason` (`halt_reason`)

At every halt, guest state is exactly the ARM architectural state at `r[15]`, except where the table says otherwise.

| Value | Name | `r[15]`, `thumb`, `it_state` | `halt_info` |
|---|---|---|---|
| 0 | `None` | never seen at a halt | 0 |
| 1 | `Svc` | the instruction after the SVC (A32 +4, T32 +2), with ITSTATE advanced | SVC immediate (A32 imm24, T32 imm8) |
| 2 | `IndirectMiss` | the branch target (`thumb` = target bit 0) | target key (§5.1) |
| 3 | `Undefined` | the undefined instruction | raw word; T32: `hw0 \| hw1 << 16` |
| 4 | `Breakpoint` | the BKPT instruction | imm16 (A32) or imm8 (T32) |
| 5 | `Poll` | the instruction that would have run next | 0 |
| 6 | `Fallback` | the first instruction translated code does not handle | §6.5 reason code |
| 7 | `Hle` | entry key of the bound function; `r[14]` = return address | HLE id (§6.6) |
| 8 | `Fault` | the faulting instruction (§3.6) | guest fault address |

## 3. AArch64 registers, entry and exit

### 3.1 Fixed map

The map follows the one #3271, #3332 and #3624 share (#3624 `engine/host/arm32_entry.S:1-7`), and adds the hash table,
the return ring and the counter state.

| Host | Holds | Notes |
|---|---|---|
| `w0` to `w12` | guest `r0` to `r12` | |
| `w13` | guest `sp` | |
| `w14` | guest `lr` | |
| `x15` | scratch | |
| `x16` | scratch; carries the target key into the dispatcher (§5.3) and the resume pc into the exit (§3.4) | |
| `x17` | scratch; carries the halt word into the exit (§3.4) | |
| `x18` | **never read or written** | the platform register on Apple platforms; Android's ShadowCallStack uses it |
| `x19` | `GuestState*` (`ctx`) | |
| `x20` | indirect-branch table base | |
| `w21` | guest Q and GE, in `qge` layout | |
| `x22` | return-ring base | |
| `w23` | return-ring byte index | |
| `x24` | reserved | holds its value across translated code; free for a later ABI version |
| `x25`, `x26` | scratch; `w25` carries `halt_info` into the exit | |
| `x27` | dispatcher entry | |
| `x28` | guest base | |
| `x29` | host frame pointer | never modified, so frame-pointer unwinding reaches the trampoline frame |
| `x30` | scratch | |
| `sp` | host stack | never modified by translated code; 16-byte aligned; signal handlers may use it |
| `v0` to `v15` | guest `q0` to `q15` | |
| `v16` to `v31` | scratch | |
| `NZCV` | guest APSR.NZCV | |
| `FPCR` | guest FP control, in the block's FP mode (§4.6) | |
| `FPSR` | guest FPSCR cumulative bits (QC, IDC, IXC, UFC, OFC, DZC, IOC) | |

**Invariants**

1. **Upper halves are zero.** Bits 63:32 of `x0` to `x14` are zero at every guest instruction boundary, because every
   write to a guest register uses a W-form instruction. The return ring (§5.2) relies on this.
2. **Guest memory goes through the window.** Every guest access is `[x28, wA, uxtw]`, or `add x16, x28, wA, uxtw`
   followed by a base-only form (exclusives, pairs, NEON). The address `wA` is computed in 32 bits first, so it wraps
   at 2^32 as on ARM.
3. **Host flags are restored.** A host sequence that writes `NZCV` for its own use saves and restores the guest flags
   (`mrs x26, nzcv` ... `msr nzcv, x26`), unless liveness (§4.4) shows guest NZCV dead at that point. Dispatch, ring
   and poll code never writes `NZCV`: they use `cbz`, `cbnz` and `eor`.

**Caller- and callee-saved registers.** Translated code never calls Rust or C directly. Every host call is a halt
through the trampoline, so the AAPCS64 caller-saved registers that hold guest state are always stored to `ctx` before
host code runs. The trampoline saves and restores the host's callee-saved state: `x19` to `x30`, `d8` to `d15` and
`FPCR`.

### 3.2 Entry

`trampoline::enter` (and `enter_raw`, which lets another thread store to `halt_req` during the call) does the
following, in order. The runtime will export it to C as `pn_arm32_enter`.

1. **Save host state.** Push `x19` to `x30` and `d8` to `d15`. Store `sp` to `ctx.host_sp` and `FPCR` to
   `ctx.host_fpcr`.
2. **Load runtime registers.** `x19` = ctx; `x28`, `x20`, `x22`, `x27` from `+0x180`, `+0x188`, `+0x190`, `+0x198`;
   `w23` from `+0x1AC`; `w21` from `+0x044`.
3. **Load guest flags and FP state.** `msr nzcv` from `+0x040`; `msr fpcr` with the VFP mode of `ctx.fpscr` (§4.6);
   `msr fpsr` with `ctx.fpscr & FPSCR_CUMULATIVE`.
4. **Load guest registers.** `w0` to `w14` from `r[0..15]`; `q0` to `q15` from `v`.
5. **Dispatch.** `x16` = `r[15] | thumb`, then `br x27`.

Entry requires `it_state == 0`. A thread inside an IT block runs in the interpreter until the block ends (§4.3).

### 3.3 Exit word

Translated code reaches every halt with this register state, then branches to `exit_common` at CODE offset 0 (§6.3):

- `w16` = resume pc (the `r[15]` value, without the T bit)
- `w17` = `halt_reason | thumb << 8 | it_state << 16`
- `w25` = `halt_info`

`exit_common` is `ldr x26, [x19, #0x1A0]` followed by `br x26`.

### 3.4 Exit routine (`ctx.exit_stub`)

1. **Store guest registers.** `w0` to `w14` to `r[0..15]`; `w16` to `r[15]`.
2. **Unpack the exit word.** `thumb`, `it_state` and `halt_reason` from `w17`; `halt_info` from `w25`.
3. **Store flags and runtime registers.** `NZCV` to `ctx.nzcv`, `w21` to `qge`, `w23` to `ring_index`.
4. **Store vector registers.** `q0` to `q15` to `v`.
5. **Merge FP status.** `ctx.fpscr = (ctx.fpscr & ~FPSCR_CUMULATIVE) | (FPSR & FPSCR_CUMULATIVE)`.
6. **Clear the monitor.** `clrex`. The restore half (§3.6) starts here, so a fault exit clears it too.
7. **Restore the host.** Restore `FPCR` from `host_fpcr`, `sp` and the saved registers, then return `halt_reason`.

### 3.5 Poll points and pausing

Pause, preemption and reading or writing a thread's context act only on a thread that is stopped at a halt. Another
thread asks for a stop by storing to `ctx.halt_req` (an atomic store). Translated code checks it at three kinds of
poll point:

- every direct branch whose target is not after the branch (`target <= address of the branch`)
- every call (§5.2)
- every indirect branch, including returns before the ring lookup (§5.2) and dispatcher entries (§5.3)

The check is `ldr w17, [x19, #0x1B0]` then `cbnz w17, <stub>`. The stub halts with `Poll`, resuming at the branch
target.

- **Bounded latency.** Blocks hold at most `max_block_insns` instructions and every loop contains a poll point, so a
  stop request is seen within a bounded number of guest instructions.
- **No interruption mid-instruction.** Nothing on the host interrupts translated code in the middle of a guest
  instruction to read or write its state: guest state is read and written only at halts.

### 3.6 Faults

The runtime (a later slice) turns a host `SIGSEGV` or `SIGBUS` whose pc lies inside CODE into `Fault`. Its handler:

1. finds the guest instruction with the reverse map (§6.3, `REVMAP`)
2. copies the signal context's `x0` to `x14`, `v0` to `v15`, `NZCV`, `w21`, `w23` and `FPSR` into `ctx`, as §3.4 would
3. resumes at the trampoline's restore half (`trampoline::restore_stub_addr`)

**Lowering order.** For an instruction with a single memory access, the host access comes before any write to a guest
register or flag by that instruction, so the reported state is the state before the instruction.

**Multi-access instructions** (`LDM`/`STM`, `PUSH`/`POP`, `VLDM`/`VSTM`, `VLDn`/`VSTn`, `LDRD`/`STRD` that are not
8-byte aligned) write back their base register last. On a fault at a later access, loaded registers may be partly
written, and earlier stores of a multi-access store may remain visible in guest memory, as ARMv8-A allows for a data
abort. Retrying the instruction rewrites those addresses with the same values, because writeback has not happened yet.
An `STM` with writeback whose base is in its list but not its lowest register runs like any other: the word it stores
for the base is UNKNOWN, and the lowering stores the base's original value there.
A guest data abort ends the process unless the game installed a user exception handler; whether 32-bit games install
one is not checked yet.

## 4. Block IR and its semantics

### 4.1 Shape

- **Blocks.** A block has one entry key (§5.1) and an entry `ItState`. Its body is a list of statements, and it ends
  in one terminator.
- **Statements.** A statement is an `Op` or a `Guarded { cond, ops }`. `Guarded` runs `ops` only if `cond` holds on
  the NZCV value current at that point. Guarded statements do not nest, because ARM predication is flat.
- **Values.** Values are SSA (`%n`), each defined once and only within its block. A value defined inside a `Guarded`
  body cannot be used outside it, and `ir::verify` rejects one that is.
- **Guest state across blocks.** It moves only through state ops, so the IR has no phi nodes.
- **Types.** `i1`, `i8`, `i16`, `i32`, `i64`, `f32`, `f64`, `v64`, `v128` and `nzcv` (a 4-bit flags value in bits
  31:28).

### 4.2 Operations

The semantics column gives the ARM pseudocode function each op implements (ARM Architecture Reference Manual names).
Where AArch64 differs, the ARM definition wins.

| Group | Ops | Semantics |
|---|---|---|
| Constants | `Const32`, `Const64`, `ConstBit`, `ConstV` | |
| Guest registers | `GetReg r`, `SetReg r, %v` (r0 to r14), `GetQge`, `SetQge`, `SetQ` (sticky OR of bit 27), `GetS/SetS n`, `GetD/SetD n`, `GetQReg/SetQReg n` | §2.1 views. r15 is never a `SetReg` target: writes to the PC are terminators (§4.3) |
| Flags | `GetNzcv`, `SetNzcv {mask}`, `MakeNzcv %n %z %c %v`, `FlagOf {N\|Z\|C\|V} %nzcv`, `CondHolds cond`, `NzcvToI32`, `I32ToNzcv` (`MRS`/`MSR`) | `SetNzcv` with a partial mask keeps the other flags |
| Integer ALU | `Binary {Add, Sub, And, Orr, Eor, Bic, Orn, Mul, UDiv, SDiv}`, `Unary {Not, Clz, Rbit, Rev, Rev16, Revsh}`, `Select %bit %a %b`, `IsZero`, `TestBit n`, `BitToI32`, `Ext {signed, bits}`, `Bfx {lsb, width, signed}`, `Bfi {lsb, width}`, `ShiftConst {kind, 1..31}` (no carry), `UMull`, `SMull`, `Add64`, `Lo32`, `Hi32`, `Pair64` | Division by 0 gives 0; `INT_MIN / -1` gives `INT_MIN` |
| Flag-producing ALU | `AddWithCarry %x %y %cin` gives `(i32, nzcv)` | `AddWithCarry`. `SUB`/`CMP` = `(x, NOT y, 1)`; `SBC` = `(x, NOT y, C)`; `RSB` = `(NOT x, y, 1)`; `RSC` = `(NOT x, y, C)`. C = NOT borrow, as on AArch64 |
| Shifter | `ShiftImm {kind, imm5} %x %cin` and `ShiftReg {kind} %x %amt %cin` give `(i32, i1)`; `ExpandImmA32 {imm12} %cin`, `ExpandImmT32 {imm12} %cin` | the §4.4 tables |
| Saturating and DSP | `SSat`/`USat {bits}`, `SSat16`/`USat16 {bits}`, `QArith {QADD\|QSUB\|QDADD\|QDSUB}` (each gives the result and a saturation bit), `Par {op, kind}` (S/U/Q/SH/UQ/UH with ADD8/ADD16/SUB8/SUB16/ASX/SAX; gives the result and GE), `Sel`, `Usad8`, `MulHalf`, `MulWord`, `MulHalfLong`, `MulDual`, `MulDualLong`, `MulHigh {sub, round}`, `Umaal`, `Crc32` (only the interpreter runs it, §4.9) | Every op that can set Q returns the bit, and lowering emits `SetQ` for it |
| Memory | `Load {size, signed}`, `Store {size}`, `LoadPair64`, `StorePair64`, `LoadAcq {size}`, `StoreRel {size}`, `LoadExcl {size, acquire}`, `StoreExcl {size, release}` (gives an `i32` status), `ClearExcl`, `Barrier {DMB\|DSB\|ISB, option}`, `CheckAlign {bytes} %addr` | §4.5 |
| FP scalar | `Bitcast` (i32 and f32, i64 and f64), `FBin {Add\|Sub\|Mul\|Div\|MaxNm\|MinNm, size}`, `FUn {Abs\|Neg\|Sqrt, size}`, `FMulAdd {size} %addend %a %b`, `FCmp {size, signalling}` (gives `nzcv`), `FCvt {to}`, `FRint {size, rounding, exact}`, `FToFixed {from, signed, bits, frac, rounding}` (a rounding other than toward zero only with `bits` 32 and `frac` 0), `FixedToF {to, signed, bits, frac, rounding}`, `FToHalf {from}`, `HalfToF {to}`, `GetFpscr`, `SetFpscr`, `SetFpscrNzcv` | §4.6 |
| NEON | `GetV/SetV {q, n}`, `VGetLane/VSetLane {size, index}`, `VDup {q, size}`, `Neon {op, elem, form} %a %b %acc` (the decoded `VOp`, one per Advanced SIMD data-processing instruction; `form` says how the operands are shaped: same width, long, wide, narrow, by immediate, or one half of `VTRN`/`VUZP`/`VZIP`), `VExt {q, imm4}`, `VTbl {len} %table... %index %dst`. `VLDn`/`VSTn` lower to `CheckAlign` for the alignment they name, then `Load`/`Store` per element (`LoadPair64`/`StorePair64` per register for one-member `VLD1`/`VST1`) and lane ops | §4.6 |
| System | `GetTpidr {rw\|ro}`, `SetTpidrurw`, `ReadCounter {phys\|virt}` (gives `i64`); `CNTFRQ` reads as `Const32 19,200,000`; `CheckEndian %value` (only the interpreter runs it, §4.9) | §4.7, §4.3 |

**Terminators**

| Terminator | Meaning |
|---|---|
| `Jump key` | Direct branch, or fallthrough at the block-length limit |
| `CondJump cond, taken, fallthrough` | Conditional direct branch |
| `Call target_key, return_key` | `BL`/`BLX` immediate (§5.2) |
| `CallIndirect %key, return_key` | `BLX` register |
| `IndirectJump %key {Return\|Other}` | `BX`, `POP {pc}`, `LDM {..., pc}`, `LDR pc`, ALU write to the PC. `Return` when the source is `lr`, or a load of the PC from `sp` |
| `Halt reason, info, resume_key, resume_it` | §2.2 |
| `If cond, then, otherwise` | A conditional instruction that ends the block other than a direct branch (`BL`, `BLX`, `BX`, a load or ALU write to the PC, `SVC`, a fallback). `then` is a `Call`, `CallIndirect`, `IndirectJump` or `Halt`; `otherwise` is a `Jump` to the next instruction, or a `Halt Poll` inside an IT block. `then` may use the values of the last `Guarded` statement before it with the same `cond` and no `SetNzcv`, which hold the instruction's own work |
| `TestJump %i1, taken, fallthrough` | `CBZ`/`CBNZ`, whose condition is a value rather than the flags |

**Where the terminators go beyond a plain branch**

- **A conditional direct branch** stays a `CondJump`; `If` is for everything else conditional that ends a block.
- **`Halt Poll` inside an IT block.** A block that ends inside an IT block without a halt of its own (the length
  limit, a known entry, or the `otherwise` of an `If`) ends with `Halt Poll` and the next instruction's ITSTATE,
  because entry keys carry no ITSTATE (§4.3). `ir::verify` allows `Poll` only with a nonzero `resume_it`.
- **Halts at the instruction.** A halt that ends a block where nothing of the instruction ran (UNDEFINED,
  UNPREDICTABLE, `UDF`, `BKPT`, a fallback, a PC write in a non-last IT slot) resumes at that instruction with its own
  ITSTATE; `SVC` resumes at the next one with the next ITSTATE. Lowering drops any op the instruction added before
  such a halt.

### 4.3 PC rules

**PC reads**

| Context | Value read |
|---|---|
| A32 | instruction address + 8 |
| T32 | instruction address + 4 |
| T32 `ADR`, `LDR` (literal), `ADD Rd, PC, #imm` | `Align(address + 4, 4)` |
| A32 `STR`/`STM` of the PC | address + 8 |

Lowering turns every PC read into a `Const32`.

**PC writes** (the ARM functions)

| Write | A32 | T32 |
|---|---|---|
| `BXWritePC` (`BX`, `BLX` register, every load to the PC) | interworking: key = value | interworking: key = value |
| `ALUWritePC` (data-processing write to the PC) | same as `BXWritePC` on ARMv7 and later | `BranchWritePC`: key = `(value & ~1) \| 1` |

A key with bit 0 clear and bit 1 set is not a valid A32 entry. It misses in the dispatcher, and the runtime reports a
PC alignment `Fault` (§2.2).

**IT blocks**

- **ITSTATE is tracked per instruction.** The decoder tracks it as it decodes, and each instruction inside an IT block
  is lowered under its own condition as a `Guarded` statement.
- **Flag setting.** 16-bit T32 instructions that set flags outside an IT block do not set them inside one. That rule
  belongs to the decoder.
- **Where a block may end.** It may end inside an IT block only at a branch in the last IT slot, or at a `Halt`. A
  halt inside an IT block records the next instruction's ITSTATE in `resume_it`. A branch inside an IT block but not
  in its last slot is UNPREDICTABLE.

**Block entry**

- **Keys.** Entry keys never carry ITSTATE.
- **Resuming inside an IT block.** A thread with `it_state != 0` resumes in the interpreter (§4.9) until its IT block
  ends, then returns to translated code through the dispatcher.

**Other rules**

- `SETEND`, and any access from PL0 to a privileged system register, ends the block with `Halt Undefined`.
- **`MSR` with the `x` field.** At PL0 the only bit it writes is E (bit 9). The engine runs little-endian only, so
  E = 0 changes nothing, and E = 1 halts `Undefined` at the `MSR`, as `SETEND` does, before any flag is written:
  lowering emits `CheckEndian` on the source value first. `MRS` reads E as 0. The `c` field changes nothing.
- A32 condition `0b1111` is the unconditional instruction space, not "never".

### 4.4 Flags: shifter carry-out and liveness

Shifter carry-out follows ARM `DecodeImmShift`/`Shift_C`, `ARMExpandImm_C` and `ThumbExpandImm_C` exactly.

**Immediate shifts**

| Encoding | Result | Carry out |
|---|---|---|
| `LSL #0` | x | C (unchanged) |
| `LSL #n`, 1 <= n <= 31 | x << n | x[32-n] |
| `LSR #0` (encodes LSR #32) | 0 | x[31] |
| `LSR #n`, 1 <= n <= 31 | x >> n | x[n-1] |
| `ASR #0` (encodes ASR #32) | x[31] in every bit | x[31] |
| `ASR #n`, 1 <= n <= 31 | x >> n, signed | x[n-1] |
| `ROR #0` (encodes RRX) | C << 31 \| x >> 1 | x[0] |
| `ROR #n`, 1 <= n <= 31 | x ror n | x[n-1] |

The decoder keeps `LSR #32`, `ASR #32` and `RRX` apart, with their encoded amount of 0.

**Register shifts** (amount = Rs[7:0])

| Shift | Amount 0 | Amount 1 to 31 | Amount 32 | Amount above 32 |
|---|---|---|---|---|
| LSL | x, C | as immediate | 0, x[0] | 0, 0 |
| LSR | x, C | as immediate | 0, x[31] | 0, 0 |
| ASR | x, C | as immediate | sign fill, x[31] | sign fill, x[31] |
| ROR | x, C | ror (amount & 31), result[31] | x, x[31] | ror (amount & 31): if that is 0, then x, x[31]; else result[31] |

**Modified immediates**

- **`ARMExpandImm_C`.** The value is `imm8 ror (2 * rot)`. The carry is C when `rot = 0`; otherwise it is the value's
  bit 31.
- **`ThumbExpandImm_C`.** When `imm12[11:10] = 00`, the value is one of `00XY`, `00XY00XY`, `XY00XY00` or `XYXYXYXY`,
  and the carry is C. Otherwise the value is `(1:imm12[6:0]) ror imm12[11:7]` and the carry is the value's bit 31.

**Flag updates by instruction class**

- **Logical `S` instructions** (`ANDS`, `ORRS`, `EORS`, `BICS`, `MOVS`, `MVNS`, `ORNS`, `TST`, `TEQ`) set N and Z from
  the result and C from the shifter carry, and leave V unchanged. AArch64 `ANDS` clears C and V, so codegen must not
  use its flags as they are.
- **`MULS`/`MLAS`** set N and Z only; C and V are unchanged.

**Dead-flag elimination** (`opt.rs`)

- It is a backward pass over one block. All four flags are live at every terminator and at every `Halt`, and across
  every memory and alignment op that can fault (§4.9).
- A guarded flag write does not kill earlier flag values.
- Loads count as effects, since they can fault, so dead-code removal keeps them.

### 4.5 Memory, ordering and exclusives

- **Plain accesses.** Plain guest loads and stores are plain host accesses. Guest and host share the ARMv8 memory
  model (AArch32 EL0 on the Switch's Cortex-A57), so barriers map one to one: `DMB <opt>` to `DMB <opt>`, `DSB <opt>`
  to `DSB <opt>`, `ISB` to `ISB`.
- **`LDRD`/`STRD`.** These lower to one 64-bit host access through `x16`: load and split, or combine with
  `orr x16, xRt, xRt2, lsl #32` then store. That keeps 8-byte-aligned accesses single-copy atomic.
- **Single-lane NEON loads.** `VLD1` to `VLD4` single-lane and all-lanes loads only read memory: `ld1 {v}[lane]`, or
  load to scratch then `ins`. They never store back (#3624 stores the loaded word back).
- **Exclusives** (from #3271 and #3624):

  | Guest | Host |
  |---|---|
  | `LDREX`, `LDREXB`, `LDREXH`, `LDAEX*` | `add x16, x28, wN, uxtw`, then `ldaxr`/`ldaxrb`/`ldaxrh` |
  | `LDREXD` | `ldaxp wT, wT2, [x16]` |
  | `STREX*`, `STLEX*` | `stlxr*` with status in `w17`, then `mov wD, w17` |
  | `STREXD` | `stlxp` |
  | `CLREX` | `clrex` |
  | `LDA*` / `STL*` | `ldar*` / `stlr*` |

  Every exit also runs `clrex` (§3.4).
- **Interpreter exclusives** (§4.9). `LoadExcl` records `excl_addr`, `excl_size` and `excl_val` and sets
  `excl_valid`. `StoreExcl` is a host compare-and-swap against `excl_val`, and fails if the monitor is closed. An ABA
  change (the value changes and changes back) lets the interpreter's store succeed where hardware would fail, so
  lock-free code that depends on hardware failing there is not supported in the interpreter.
- **Unaligned accesses.** Single loads and stores (`LDR`, `LDRH`, `STR` and the like, ARM `MemU`) may be unaligned on
  normal memory, as on the guest. Exclusives keep their alignment faults.
- **Word-aligned forms.** ARM reads and writes `VLDR`, `VSTR`, `VLDM`, `VSTM`, `VPUSH` and `VPOP` through `MemA`,
  which faults on an address that is not a multiple of 4 whatever SCTLR.A says. Lowering puts a `CheckAlign {4}`
  before their first access. `LDRD`, `STRD`, `LDM`, `STM` and multi-register `PUSH`/`POP` use `MemA` too and get the
  same check on their lowest address. Word alignment is enough: ARMv8 never asks `LDRD` for 8 bytes. A one-register
  `PUSH`/`POP` is an `STR`/`LDR` (`MemU`) and is not checked. The check comes before any access, so an unaligned `STM`
  writes nothing.

### 4.6 Floating point and FP mode

**FPSCR bits.** `FPSCR_MASK = 0xFFC0_009F` (NZCV, QC, AHP, DN, FZ, RMode, IDC, IXC, UFC, OFC, DZC, IOC) and
`FPSCR_CUMULATIVE = 0x0800_009F`. `VMSR FPSCR` stores `value & FPSCR_MASK`, so Len, Stride and the trap enables read
back as 0. After `VMSR` of `0xFFFFFFFF`, qemu-arm 8.2.2 (`-cpu max`) reads back `0xFFFF009F`, and the AYN Thor read
back `0xFFC8009F` in every run (the runs were not pinned to one core); what a Cortex-A57 reads back is not checked yet.

**FP modes.** FPSCR's control bits sit at the same positions as AArch64 FPCR's (AHP 26, DN 25, FZ 24, RMode 23:22).

| Mode | Host FPCR |
|---|---|
| VFP | `fpscr & 0x07C0_0000` |
| NEON standard | `(fpscr & 1 << 26) \| 1 << 25 \| 1 << 24` (DN, FZ, round to nearest; AHP kept) |

The NEON standard mode is the ARM "standard FPSCR value" for Advanced SIMD, as #3271 uses it.

**FP mode is block state**

- **At block boundaries.** At every block entry and every terminator, host FPCR is in VFP mode.
- **Inside a block.** Codegen tracks the mode op by op and writes FPCR only where it changes. A run of NEON float ops
  switches once on entry and back once before the next VFP op or the terminator.
- **`VMSR` inside a block.** A `VMSR` ends the current mode run and reloads VFP mode.

**Status flags**

- Cumulative bits stay in host FPSR while translated code runs. `VMRS` merges FPSR into `ctx.fpscr`, and the exit
  does too (§3.4).
- `FCmp` writes FPSCR.NZCV and never APSR. Codegen saves guest NZCV, runs `fcmp`, stores the host flags to
  `fpscr[31:28]`, then restores guest NZCV. The VCMP and FCMP flag encodings are the same: equal `0110`, less `1000`,
  greater `0010`, unordered `0011`.
- `VMRS APSR_nzcv, FPSCR` copies `fpscr[31:28]` to the guest flags.
- **In the IR**, `VCMP` is `FCmp` then `SetFpscrNzcv`; `VMRS APSR_nzcv, FPSCR` is `GetFpscr`, `I32ToNzcv`, `SetNzcv`
  all four. `VMSR` is `SetFpscr`, which applies `FPSCR_MASK`.
- **FP ops are effects.** Every FP op that rounds or compares raises cumulative flags, so dead-code removal keeps it
  even when its value is unused. `FUn Abs` and `FUn Neg` only change the sign bit, never quiet a NaN, and raise
  nothing (ARM `FPAbs`, `FPNeg`).

**Arithmetic.** Lowering follows the ARM pseudocode in operand order, because NaN propagation depends on it:

- **`VMLA`, `VMLS`, `VNMLA`, `VNMLS`** are not fused. They lower to two roundings: `FMul`, then `FNeg` as needed, then
  `FAdd`, with the operands in the ARM order. Example: `VNMLA` = `FAdd(FNeg(d), FNeg(round(n * m)))`.
- **Fused forms.** Only `VFMA`/`VFMS`/`VFNMA`/`VFNMS` use AArch64 fused ops. They lower to one `FMulAdd(addend, a,
  b)` with the negations in the ARM order: `VFMS` negates `n`, `VFNMS` negates `d`, `VFNMA` both.
- **`VNMUL`** is `FUn Neg` of the rounded product, never a fused op.
- **`VSEL`** is `CondHolds` and `Select`: it reads APSR, raises nothing and passes NaNs through.
- **`VRECPS`/`VRSQRTS`** follow ARM's AArch32 `FPRecipStep` and `FPRSqrtStep` (`fp.rs`): NaNs are processed first;
  infinity times zero, a flushed denormal counting as zero, is a zero product, so the result is 2 or 1.5 with no IOC.
  Otherwise the rounded product is subtracted from 2, or from 3 and halved with one rounding (`FPHalvedSub`). This
  gives the same values as #3271's fused result for a NaN product, since the only NaN product without a NaN operand
  is infinity times 0.
- **NEON floats in the interpreter** run under `StandardFPSCRValue` (DN, FZ, round to nearest; AHP kept) whatever the
  guest's FPSCR mode, and OR their cumulative flags into FPSCR. `VMLA`/`VMLS.F32` round the product first;
  `VFMA`/`VFMS` are fused. Against the host's ASIMD unit with FPCR = DN | FZ, results and flags match bit for bit
  (`tests/neon_hw_tests.rs`), with `VRECPS`/`VRSQRTS` checked against `fmul` then the subtraction on inputs without
  infinities, and by worked cases for infinity times 0.
- **`VTBL`/`VTBX`** force any index of 8 times the table length or more to `0xFF` before `tbl`/`tbx`: `VTBL` then
  gives 0, `VTBX` the destination's byte.
- **Rounding instructions**

  | Guest | Rounding | Inexact | Host |
  |---|---|---|---|
  | `VCVT` (float to int) | toward zero | | |
  | `VCVTR` | FPSCR mode | | |
  | `VRINTR` | FPSCR mode | not raised | `frinti` |
  | `VRINTX` | FPSCR mode | raised | `frintx` |

  #3624 emits `frintx` for `VRINTR`, which raises IXC.
- **Conversion flags.** An out-of-range conversion sets IOC only, never also IXC (ARM `FPToFixed`). Codegen leaves no
  extra IXC from a rounding step.
- **Fixed point.** `VCVT` to fixed point rounds toward zero and saturates to 16 or 32 bits; the result is sign- or
  zero-extended to the S register, or to 64 bits in a D register. From fixed point it rounds to nearest (ties to even)
  whatever FPSCR.RMode says (`FixedToFP(..., FPRounding_TIEEVEN)`), from the low 16 or 32 bits; only `VCVT` from an
  integer rounds by the FPSCR. The differential fuzzer found this against qemu-arm.
- **Half precision.** `VCVTB`/`VCVTT` write only their half of the S register. FPSCR.AHP picks IEEE or the
  alternative format; to the alternative format, a NaN gives zero and an infinity or overflow gives the largest value,
  each with IOC. FZ never applies to half precision (ARMv8.0 has no FZ16).
- **Registers and memory.** S registers are `f32`, D registers `f64`; S(2n) and S(2n+1) are the low and high halves
  of D(n) (§2.1). A D register moves as one 64-bit access. `VLDM`/`VSTM` do every access, then write the registers,
  then the base (§3.6).
- **Reference semantics.** The interpreter computes every FP op in software (`arm32-core/src/fp.rs`: ARM `FPRound`,
  NaN processing, FZ, DN, AHP and the cumulative flags), independent of the host FP unit. On an AArch64 host its
  results and flags match the host's scalar FP bit for bit in random FPSCR modes (`tests/fp_tests.rs`). That host is
  not a Cortex-A57: the differential tests compare with qemu-arm and with the CPU itself (§7).
- **NEON saturation.** NEON saturating ops set FPSCR.QC. It is bit 27 in both FPSCR and FPSR, so host `sq*`/`uq*` ops
  set it directly.

### 4.7 CP15 and the counter

| Guest | Lowering |
|---|---|
| `MRC p15, 0, Rt, c13, c0, 2` | `GetTpidr rw` (`ldr wT, [x19, #0x50]`) |
| `MCR p15, 0, Rt, c13, c0, 2` | `SetTpidrurw` |
| `MRC p15, 0, Rt, c13, c0, 3` | `GetTpidr ro` (`ldr wT, [x19, #0x54]`) |
| `MCR` to `TPIDRURO` | `Halt Undefined` |
| `MRC p15, 0, Rt, c14, c0, 0` (CNTFRQ) | `Const32 19200000` |
| `MRRC p15, 0, Rt, Rt2, c14` (CNTPCT) / `MRRC p15, 1, ..., c14` (CNTVCT) | `ReadCounter`, low word to Rt, high word to Rt2 |
| `MCR p15, 0, Rt, c7, c10, 4` (CP15DSB) | `Barrier Dsb`, option SY; Rt is not read |
| `MCR p15, 0, Rt, c7, c10, 5` (CP15DMB) | `Barrier Dmb`, option SY; Rt is not read |
| `MCR p15, 0, Rt, c7, c5, 4` (CP15ISB) | `Barrier Isb`, option SY; Rt is not read |
| any other CP15 or CP14 access | `Halt Undefined` |

`ReadCounter` is inline and touches no flags (#3624 goes through a trampoline instead):

```
mrs  x16, cntvct_el0
ldr  x17, [x19, #0x1B8]      // cnt_scale
mul  x25, x16, x17
umulh x26, x16, x17
extr x16, x26, x25, #32      // (host * scale) >> 32
ldr  x17, [x19, #0x1C0]      // cnt_offset
sub  x16, x16, x17
```

The runtime's `svcGetSystemTick` uses the same formula and fields, so both report one clock, as #3624's do.

`CRC32` and `CRC32C` lower to `Crc32`, which only the interpreter runs (§4.9). Cryptography instructions are decoded
but lowered through the fallback in this version (§6.5 reason 3).

### 4.8 Block discovery and translation coverage

**Seeds** (the caller reads them from the modules)

- the module entry point
- every `STT_FUNC` symbol in `.dynsym` and `.symtab`; bit 0 of the value selects T32
- every relocated word (`R_ARM_RELATIVE`, `R_ARM_ABS32`, `R_ARM_GLOB_DAT`, `R_ARM_JUMP_SLOT`) whose value falls inside
  a module's `.text`; bit 0 selects T32
- every entry of `.init_array` and `.fini_array`
- HLE-bound symbols (§6.6)
- keys the runtime recorded from `IndirectMiss` halts in an earlier run (`Reason::Missed`); bit 0 selects T32. The
  runtime that records them comes in a later slice

**Traversal**

- Discovery follows direct branches, calls (with the mode switch for `BLX` immediate), conditional fallthroughs,
  call-return addresses and the instruction after an `SVC`.
- Every `MOVW`/`MOVT` pair (when both predicates can pass) and literal-pool word that traversal reaches, whose value
  falls in `.text`, is a seed too; bit 0 selects T32.
- The cases of a `switch` table that traversal reaches are seeds too (`Reason::Table`): the A32 offset table that the
  NDK's clang emits (`add rA, pc, #imm`, `ldr rB, [rA, rI, lsl #2]`, `add pc, rA, rB`, target = table + word, bit 0
  selects T32), T32 `TBB` and `TBH` (target = PC read + 2 * entry), and A32 `add pc, pc, rI, lsl #2` with a row of
  instructions after it. A `cmp rI, #imm` before the jump, in its block or through an `HI`, `CS`, `LS` or `CC` branch
  that ends the block before, gives the number of slots (at most 65,536). Without one, reading stops at the first
  target outside `.text` or inside the table, at the lowest case found so far, or after 1,024 slots; a row slot must
  then be an unconditional `B` into `.text`. Guessing is safe: an entry that is not code is never jumped to.
- There is no linear sweep.
- A word decoded as `Undefined` ends its block with `Halt Undefined`.

**Return addresses are block entries.** The return address of every `Call`/`CallIndirect` is a block entry with
translated code in the same artifact. This holds even when it decodes to data, because a block that ends in
`Halt Undefined` is still a valid translation of that key. The one exception is a call at the end of `.text`, whose
return address is outside it: the call sets `lr` and jumps without pushing the ring, and a return there goes through
the dispatcher.

**Thumb reached only through a pointer.** Such code is covered by the relocation and literal seeds. When a seed
misses, the dispatcher misses at run time, and the runtime runs the interpreter from that key until it reaches a
translated entry. The program stays correct in either case (#3624 found T32 only through `BLX`-immediate targets).

**Fallbacks.** An instruction that lowering does not handle ends the block with `Halt Fallback` and is recorded in
`FALLBACK` (§6.5). For a conditional one, its condition is tested inline first, so a false condition falls through
(#3271's case). The interpreter re-evaluates the condition, so a halt without the inline test would be slow but still
correct.

**Block limits.** At most `max_block_insns` guest instructions, default 256. A block also ends at any terminator, at
`SVC`, `BKPT` and `UDF`, and at any address that is a known entry of another block.

**Overlapping blocks are allowed.** A key discovered inside an existing block gets its own block, with code
duplicated from that point. An entry inside an IT block does not split it, since entry keys carry no ITSTATE.

**Two passes.** Discovery drops each block's IR once it has the block's successors and values, and keeps its span:
where it ends and its `FALLBACK` record. A new entry finds the blocks that run through it by their start, which lies
in the same instruction set at most `max_block_insns` four-byte instructions before it, and builds them again. Code
generation builds every block again from the final entries, which gives the same block discovery built last.

### 4.9 The shared interpreter

`interp::run` executes IR, which it lowers from `DecodedInsn` through the same `lower.rs` path, so translated code and
the interpreter have one semantic definition.

- **Decoding.** `CodeSource` supplies instruction bytes.
- **Running.** It runs until it reaches a key present in the runtime's entry table with `it_state == 0`, or until a
  halt or `budget` instructions. Every instruction boundary is a poll point (§3.5): with `halt_req` set, it halts
  `Poll` before the next instruction.
- **Stops from another thread.** `run` takes a `&mut GuestState`, so no other thread touches the state during the
  call. `run_raw` takes a raw pointer with the contract of `enter_raw` (§3.2): another thread may store to `halt_req`
  during the call, and only atomically. It runs on a copy of the architectural part (up to 0x180) and the counter
  fields, loads `halt_req` through the pointer at every poll point, and writes only the architectural part back
  when it returns, so a stop request stays set.
- **At every block boundary,** it reads and writes `GuestState` exactly as §2 defines it.
- **Faults.** `run` lowers one instruction per block and restores the architectural part of `GuestState` (up to
  0x180: all registers, PC, ITSTATE, flags and the monitor) to before the faulting instruction. The runtime part
  stays, so a stop request stored into `halt_req` during the access is kept. Single-access instructions leave memory
  untouched; multi-access stores (`STM`, `PUSH`, `VSTM`, `VSTn`) may leave earlier stores visible (§3.6).
- **Interpreter-only ops.** `Crc32` and `CheckEndian` run only here. Code generation leaves a block that holds one to
  the interpreter (§6.3), which runs it and goes on.
- **A fallback here is final.** A `Halt Fallback` from `run` (an instruction with no lowering, reasons 1 to 3 of
  §6.5) means nothing in the engine can run that instruction. `run` returns it once, at the instruction, with the
  state before it. The runtime does not enter the interpreter or translated code at that key again: it stops the
  thread and reports the key and the reason.

**Resuming after a fault in translated code**

- A fault inside a translated block resumes at the faulting instruction, never at the block's start. The registers
  before that instruction are exact (except partial register loads on multi-access faults, §3.6). Re-running the
  block would repeat earlier instructions' writes.
- Dead-flag elimination (§4.4) keeps all four flags live across every memory and alignment op that can fault, so
  `NZCV` is exact at fault points as well as at block exits.

## 5. Indirect-branch table and return-address ring

### 5.1 Hash table

- **Key.** A key is `guest_address | T`. A32 keys have bits 1:0 = 00, and T32 keys have bit 0 = 1.
- **Table.** `slots = N + 8` entries of 16 bytes, `{ key: u64, host: u64 }`. N is a power of two at least
  `max(1024, 2 * entries)`. An empty slot has `key = u64::MAX`, `host = 0`. `ctx.hash_shift = 32 - log2(N)`.
- **Hash.** `h = (key.wrapping_mul(0x9E37_79B1)) >> hash_shift`, in 32-bit arithmetic. A key's probe sequence is
  slots `h, h+1, ..., h+7`, and it never wraps, because the table has 8 overflow slots after slot N-1.
- **Build.** `format::build_hash_table` inserts `ENTRIES` (§6.3) in ascending key order. If a key would need more
  than 8 probes, N doubles and the build restarts. The result depends only on the entry set; repeated keys are refused.
- **Contents.** Every block entry, every HLE entry, and no interpreter-only key.

### 5.2 Return ring

**Layout.** Each guest thread has 1,024 bytes, 16-byte aligned, at `ctx.ring`. It holds two arrays of 64 entries:

| Offset | Array | Contents |
|---|---|---|
| `+0x000` | `guest[64]` (`u64`) | expected return key, zero-extended |
| `+0x200` | `host[64]` (`u64`) | host entry |

- **Index.** `w23` is a byte index, a multiple of 8 in `[0, 0x1F8]`.
- **Initial state.** Every `guest` slot holds `u64::MAX`, which never equals a zero-extended 32-bit key.
- The size and register roles follow #3332's ring.

**Call** (`Call T, R`; for `CallIndirect`, the key is computed into `w16` before these steps, so `BLX LR` branches to
the old LR, and the poll stub resumes at that key):

```
movz/movk w14, #R               // guest lr = R (R | 1 for a T32 caller)
ldr  w17, [x19, #0x1B0]         // poll point (arm32.md §3.5)
cbnz w17, poll_stub
add  w23, w23, #8
and  w23, w23, #0x1F8
str  x14, [x22, x23]            // guest[idx] = R
adr  x25, host(R)               // or a veneer to it (arm32.md §6.3)
add  x17, x22, #0x200
str  x25, [x17, x23]            // host[idx] = translated entry of R
b    host(T)                    // CallIndirect: br x27 (w16 already holds the key)
```

**Return** (`IndirectJump %key Return`, key in `x16`):

```
ldr  w17, [x19, #0x1B0]
cbnz w17, poll_stub             // resume at w16 without popping the ring
ldr  x17, [x22, x23]
eor  x17, x17, x16
cbnz x17, 1f                    // mismatch: fall back to the hash table
add  x17, x22, #0x200
ldr  x17, [x17, x23]
sub  w23, w23, #8
and  w23, w23, #0x1F8
br   x17
1: br x27
```

The poll comes before the lookup because a full ring can keep predicting the same return after it wraps. On a stop,
the ring index is kept and the thread resumes at the target key, including its Thumb bit. The sequences keep #3332's
flag-free form, with one base register for both arrays.

**Validity rule**

- **What a hit guarantees.** A hit requires `guest[idx] == key`, and `host[idx]` was written only as the translated
  entry of exactly that key in the loaded artifact.
- **The ring is only a predictor.** A miss, a stale index, `longjmp` or a tail call costs time, never correctness.
  The index moves only on a call and on a hit.
- **Invalidation.** When CODE is unmapped or replaced, the runtime refills every thread's `guest[]` with `u64::MAX`.
  The ring never needs invalidating when guest data changes.
- **HLE returns** (§6.6). The runtime pops one entry if `guest[idx] == lr`, then resumes at `lr`.

### 5.3 Dispatcher (`ctx.dispatcher`)

- **Input.** `x16` = key.
- **Clobbers.** `x16`, `x17`, `x25`, `x26`, with `NZCV` preserved. It never returns.

```
dispatch:
    ldr  w17, [x19, #0x1B0]     // poll point
    cbnz w17, poll_exit         // halt Poll, resume key = x16
    movz w17, #0x79B1
    movk w17, #0x9E37, lsl #16
    mul  w17, w16, w17
    ldr  w25, [x19, #0x1A8]
    lsr  w17, w17, w25
    add  x17, x20, x17, lsl #4
    mov  w25, #8
2:  ldr  x26, [x17]
    eor  x26, x26, x16
    cbz  x26, 3f
    add  x17, x17, #16
    sub  w25, w25, #1
    cbnz w25, 2b
    b    miss_exit              // halt IndirectMiss, info = key
3:  ldr  x17, [x17, #8]
    br   x17
```

Codegen may inline the first probe at hot indirect sites, provided it keeps the same contract.

### 5.4 Code replaced at run time

Translated code is valid only for the module bytes it was made from, at the address it was made for, because it holds
absolute guest keys. The runtime (a later slice) loads each module at its `MODULES` record's `guest_base` or rejects
the artifact; `verify_modules` compares only the digests (§6.2). When a module is unloaded, or another one is loaded
where it was, the runtime keeps this order:

- **Threads stop first.** It sets `halt_req` on every guest thread and waits until each one is stopped at a halt
  (§3.5). The hash table and the rings change only then, because a lookup reads a slot's key and its host address
  with two loads, and a ring hit reads `guest[]` and `host[]` the same way.
- **Hash table.** It clears the module's keys (`key = u64::MAX`, `host = 0`). That leaves every other key intact,
  because a lookup always reads all 8 slots of its probe sequence and never stops at an empty one (§5.3). New keys
  come from `format::build_hash_table` over the new entry set, which may make N larger.
- **Return rings.** It refills every thread's `guest[]` with `u64::MAX` (§5.2), so no `host[]` entry of the old code
  can be reached. A return into the old module then goes to the hash table, misses and halts `IndirectMiss`.
- **Code.** It unmaps the old code only after that, and resumes the threads last.

A module the artifact does not cover has no keys in the table, so its code runs in the interpreter (§4.8) until a
later Prepare covers it. Code a game writes or changes in memory itself is outside this design: the translator assumes
that a module's `.text` does not change while it is mapped. Not checked yet: whether a 32-bit game does either.

## 6. AOT artifact format (`ARTIFACT_FORMAT = 1`)

One file per title build, covering all modules. Every integer is little-endian. `format::ArtifactView::parse` checks
every rule below that the file alone can show; `verify_modules` checks the module digests and `verify_options` the
options digest.

### 6.1 Header (0x80 bytes) and section table

| Offset | Type | Field |
|---|---|---|
| 0x000 | `[u8; 8]` | magic `b"PNA32XL\0"` |
| 0x008 | `u32` | `format_version` = 1 |
| 0x00C | `u32` | `header_size` = 0x80 |
| 0x010 | `u32` | `xlate_abi` = 1 (§2, §3, §5) |
| 0x014 | `u32` | `xlate_revision`: changes with any change to translated output |
| 0x018 | `u32` | `flags`: bit 0 = contains T32 code; others 0 |
| 0x01C | `u32` | `module_count` |
| 0x020 | `[u8; 32]` | `input_digest` = SHA-256 of the `MODULES` section bytes |
| 0x040 | `[u8; 32]` | `options_digest` = SHA-256 of the canonical encoding of the translation options |
| 0x060 | `u32` | `section_count` |
| 0x064 | `u32` | `code_align` = 0x4000 |
| 0x068 | `u64` | `total_size`: the file size, including the trailer |
| 0x070 | `[u8; 16]` | zero |

The section table follows at 0x80: `section_count` entries of 24 bytes, `{ kind: u32, entry_size: u32, offset: u64,
size: u64 }`, in ascending `kind`.

- **Alignment.** Each section starts on a 16-byte boundary, and `CODE` starts on a 0x4000 boundary in the file, so it
  can be mapped directly on 16 KiB-page hosts.
- **Trailer.** The last 32 bytes are SHA-256 of bytes `[0, total_size - 32)`.

| Kind | Section | Entry size |
|---|---|---|
| 1 | `MODULES` | 64 |
| 2 | `LAYOUT` | 16 |
| 3 | `CODE` | 1 |
| 4 | `ENTRIES` | 8 |
| 5 | `REVMAP` | 12 |
| 6 | `FALLBACK` | 8 |
| 7 | `HLE` | 12 |
| 8 | `STRINGS` | 1 |

All eight sections are present, possibly empty.

**`options_digest`** (`format::options_digest`) is SHA-256 of `b"PNA32OPT"`, then as `u32`s the encoding version (1),
`max_block_insns` and the number of HLE bindings, then each binding, sorted by name: the name's length as a `u32`, its
bytes and the binding's id. Repeated identical bindings count once.

### 6.2 Binding and rejection

**`MODULES` record (64 bytes), in load order**

| Offset | Type | Field |
|---|---|---|
| +0x00 | `[u8; 32]` | `file_sha256` |
| +0x20 | `u32` | `guest_base` |
| +0x24 | `u32` | `image_size` |
| +0x28 | `u32` | `text_off` |
| +0x2C | `u32` | `text_size` |
| +0x30 | `u32` | `flags` |
| +0x34 | `u32` | `name_off` (into `STRINGS`) |
| +0x38 | `[u8; 8]` | zero |

**When an artifact is rejected.** Rejection means "Prepare again", never "run anyway". The runtime rejects an
artifact when:

- magic, `format_version` or `xlate_abi` differ from its own
- `xlate_revision` differs from the translator revision the runtime was built with
- any module's SHA-256 differs from the file it is loading
- `options_digest` differs from the digest of the runtime's own options
- the module count or order differs
- the trailer digest fails
- a record is malformed: an `ENTRIES` or `REVMAP` offset that is not a whole aligned instruction inside `CODE`, an
  invalid key (§5.1), keys out of order or repeated, an unknown `REVMAP` kind, populated `CODE` whose first `REVMAP`
  record is not the `exit_common` stub at offset 0, or a reserved flag, field or padding that is not zero

#3332 binds its output to its inputs; #3624's check leaves the translator out. Here both the inputs and the
translator revision are bound.

**Keeping `xlate_revision` honest.** A golden test (`codegen_tests.rs`) hashes the artifact of a fixed synthetic
module set. A second test (`difftest/main.rs`) hashes the code that every corpus program and the first 1,000 fuzz cases
of each instruction set translate to, unoptimized and optimized, and pins it with the revision it was taken at. A change
to translated output fails CI until `xlate_revision` is bumped and both are pinned again.

### 6.3 Code, entries and reverse map

**`CODE`**

- **Contents.** Position-independent AArch64. Branches inside `CODE` are PC-relative, runtime services are reached
  through `ctx` and `x27`, and guest addresses are absolute immediates, because the layout is fixed (§6.4).
- **Fixed start.** Offset 0 holds `exit_common` (§3.3); offsets 8 to 16 are zero padding.
- **Long branches.** Branches past their reach are relaxed without a register.
  - A backward `B.cond`, `CBZ` or `CBNZ` past 1 MiB becomes the inverted branch over a `B`; a backward `ADR` past
    1 MiB becomes `ADRP` and `ADD`.
  - Forward branches and return `ADR`s that could fall out of reach get veneers in islands: a `B` over the island,
    then one `B` to each target. Islands go between blocks and stubs, and inside a block long enough to need one. An
    `ADR` takes the veneer's address, which branches on when used as a return address. Veneers chain, so a forward
    `B` reaches past 128 MiB.
  - A block more than 128 MiB back is reached through the dispatcher (`w16` = key, `br x27`), and an exit that far
    from offset 0 repeats `exit_common`'s two instructions.
  - Every veneer has a `REVMAP` record of kind 1.
- **No relocations.** Format 1 has no relocation section.

**`ENTRIES`** is a list of `{ key: u32, code_off: u32 }`, sorted by `key`, with unique keys. It holds every block
entry and every HLE stub.

**A block code generation cannot translate** does not stop the translation. Its key gets a `Halt Fallback` exit
(reason 4, §6.5) that resumes at the key itself, so the interpreter runs the block. Blocks that hold an
interpreter-only op (`Crc32`, `CheckEndian`, §4.9) are such blocks. Code generation lists the key with the error,
for `FALLBACK`. The output is the same as if that block had been the exit from the start. A translated block that can
end with an exclusive reservation open (an `LDREX*` with no unconditional `STREX*` or `CLREX` after it) and branches
to such a block, or ends inside an IT block, goes to the interpreter as well, until no such block is left. Its exit
would run `clrex` (§3.4), so the `STREX*` the interpreter runs would always fail; the interpreter runs the pair and
keeps going across entries while the reservation is open.

**`REVMAP`** is a list of `{ code_off: u32, key: u32, it_state: u8, kind: u8, _: u16 }`.

- **Sorting.** It is sorted by `code_off`, strictly ascending. The first entry has `code_off = 0`.
- **Lookup.** To find a host pc, take the entry with the largest `code_off <= pc - CODE base`.
- **Kinds.** `kind = 0` marks the first host instruction of a guest instruction. `kind = 1` marks a stub or veneer
  (`exit_common`, poll and exit stubs, veneers), whose `key` is the key it resumes.
- **No ordering assumed for keys.** Lookup assumes nothing about the order of `key` values: guest addresses may
  decrease between entries, and T32 and A32 entries may interleave (#3624's lookup assumes both).

### 6.4 Guest layout (`LAYOUT`)

The layout is planned once, at Prepare, so guest addresses are constants in `CODE`. The planner comes with the
loader, in a later slice; this version writes and reads the records.

- **Runtime checks.** The runtime places every region exactly as recorded, and rejects the artifact if a region
  overlaps another, is not 64 KiB aligned, or goes past 2^32.
- **Portability.** The 64 KiB alignment does not depend on the host page size (4 KiB or 16 KiB), so one artifact
  serves both.

**Record** (16 bytes): `{ kind: u32, base: u32, size: u32, perms: u32 }`, sorted by `base`.

| Kind | Region |
|---|---|
| 1 | Module span, one per module, in `MODULES` order |
| 2 | Heap |
| 3 | Alias |
| 4 | Stack |
| 5 | TLS |
| 6 | Aux |
| 7 | HLE token window |
| 8 | Host-blob (font) mirror |
| 9 | Vulkan placed-mapping range |
| 10 | NRO slack |
| 11 | Guard |

- **Required regions.** Low guard `[0, 0x0001_0000)` and top guard `[0xFE00_0000, 2^32)`.
- **Guard pages.** The host reserves another 64 KiB `PROT_NONE` after the 4 GiB window, so a multi-byte access at the
  end of guest space faults.

### 6.5 `FALLBACK`

A list of `{ key: u32, reason: u32 }`, sorted by key. It is diagnostic only; the runtime does not need it to run.

| Reason | Meaning |
|---|---|
| 1 | Instruction with no lowering |
| 2 | UNPREDICTABLE encoding |
| 3 | Crypto instruction (`AES*`, `SHA*`, `VMULL.P64`) not lowered in this version |
| 4 | Block that code generation could not translate (§6.3) |

### 6.6 HLE bindings

**`HLE` record.** `{ key: u32, id: u32, name_off: u32 }`, sorted by key.

- **Resolution.** Prepare resolves each bound symbol against the modules' `.dynsym` and `.symtab`, and records the
  defining function's key.
- **The stub.** That key gets an exit stub instead of a translation: `w16` = key without T, `w17` = `Hle | T << 8`,
  `w25` = id. A binding takes precedence over a block at the same key.
- **Calls.** Calls to it push the ring as usual.
- **Unresolved symbols** produce a diagnostic, not an error.
- **In `options_digest`** a binding counts by its symbol name and its id (§6.1). The id is what the stub exits with,
  and the name decides which function is bound. The key is left out: it follows from the modules, which
  `input_digest` covers.

Binding by defining symbol covers every caller, including internal and virtual calls, and writes nothing into guest
memory. A GOT/PLT redirect, as in #3332, writes guest memory and covers only imported calls.

### 6.7 Determinism

The same inputs and options produce byte-identical files on the phone and on a PC, as #3271's translator does:

- no `HashMap` iteration order reaches the output
- every table is sorted as specified
- there are no timestamps or host paths
- parallel work, if added later, is merged in module and key order

## 7. Differential tests and carry-over vectors

`arm32-xlate/tests/difftest` runs each ordinary case three ways and requires them to agree: the oracle, the IR
interpreter (§4.9), and the translated AArch64 code (§3), unoptimized and optimized. The oracle is
`qemu-arm -cpu max`, or, with `ARM32_ORACLE=cpu`, the CPU itself on an AArch64 machine whose kernel runs AArch32
programs. They compare r0 to r15, NZCV, Q and GE, the T bit, ITSTATE, FPSCR (masked by `FPSCR_MASK`), d0 to d31,
the test page, and how the run stopped. The native leg runs on Linux and Android on AArch64; elsewhere the oracle
and the interpreter run. Some corpus cases compare less, and say so: the two-thread cases run only natively and check
their result directly, the `SVC` case leaves the oracle out, the fallback cases compare it only up to the fallback
word, the cases for interpreter-only ops (§4.9) leave translated code out, and CO-17, the overlapping permutes and
the `STM` that stores its base after a lower register compare it only on what the architecture fixes. Where the
architecture fixes the answer, a case also checks it directly.

- **Corpus** (`corpus.rs`): hand-written cases, one or more per carry-over vector below.
- **Fuzzer** (`fuzz.rs`): seeded random straight-line A32 and T32 blocks, limited to what the Cortex-A57 implements
  at AArch32 EL0 (ARMv8.0 A32 and T32, VFP, Advanced SIMD and the ARMv8 AArch32 additions such as `LDA`/`STL`,
  `VRINT*`, `VCVT{A,N,P,M}`, `VSEL`, `VMAXNM`/`VMINNM`). `ARM32_FUZZ_SEED` and `ARM32_FUZZ_CASES` pick the seed and
  the cases per instruction set. Exclusives, `MRS`, `MSR` with the `x` field, `VMSR`, CP15, CRC32 and crypto are
  left out of it; the corpus covers them but `MRS` and the CP15 accesses other than the barriers.
- **Crypto** is decoded but takes the fallback in this version (§6.5 reason 3). Whether the Switch's A57 implements
  the crypto extension at AArch32 EL0 is not checked yet. `CRC32` and `MSR` with the `x` field run in the
  interpreter (§4.9) and are compared with the oracle there; `MSR` with E = 1 is checked directly, as qemu would
  switch to big-endian.

Each test that carries a finding over from an earlier pull request names its source in a comment, such as
`// carry-over: #3271 packer/tests/test_a32_translate_mem.py:135-144`.

| ID | Vector | Source | Tests |
|---|---|---|---|
| CO-01 | Exclusives emit `LDAXR*`/`STLXR*`/`LDAXP`/`STLXP`; every exit runs `clrex`; a two-thread spinlock with no `DMB` | #3271 `test_a32_translate_mem.py:135-144`, #3624 `arm32_xlate.c:1952-1956` | `codegen_tests.rs`, corpus |
| CO-02 | Single-lane `VLD1` to `VLD4` never writes memory: read-only page, concurrent store | #3624 `arm32_xlate.c:984-987` | corpus |
| CO-03 | `VRECPS`/`VRSQRTS` rounding, NaN product | #3271 `emit_neon.py:308-321` | corpus |
| CO-04 | `VTBL`/`VTBX` out-of-range indices, 1 to 4 registers | #3271 `emit_neon.py:117-140` | corpus |
| CO-05 | A false-condition word with no lowering does not halt | #3271 `translate.py:106` | `lower_tests.rs`, corpus |
| CO-06 | Q set by `SSAT`/`USAT`/`SMLAxy`/`QADD`; `VRINTR` raises no IXC; T32 `SVC` resume pc = +2 | #3624 | corpus |
| CO-07 | The full FPSCR compared at every exit; NEON and VFP mixed in one block; `VMSR` inside a NEON run | #3271 `emit_neon.py:284-291`, #3624 `arm32_xlate.c:742-746` | corpus |
| CO-08 | A T32 function reached only through a pointer runs (translated if seeded, else interpreted) | #3624 `tools/arm32_thumb.py:28-38` | corpus |
| CO-09 | Ring: hit, miss, mismatched return (`longjmp` shape), 65-deep recursion, a stop after entry with all 64 return tags matching | #3332 `prepare_encoder.py:8-78`, `tests/translation.c:76` | `codegen_tests.rs`, corpus |
| CO-10 | Every call's return address has an `ENTRIES` key | all three translate per word | `codegen_tests.rs` |
| CO-11 | `MRRC` CNTPCT/CNTVCT matches the runtime tick formula | #3624 `arm32_xlate.c:1615-1624`, `hle_arm32.c:174` | `codegen_tests.rs` |
| CO-12 | `REVMAP` lookup with decreasing keys and interleaved T32 and A32 | #3624 `dm.h:138-181` | `codegen_tests.rs` |
| CO-13 | `x18` and `x24` hold a sentinel value across translated code | #3624 `arm32_entry.S:5` | `a64_runner.rs` |
| CO-14 | An artifact is rejected on any stamp, digest, order or trailer mismatch; golden artifact hash | #3332 `pack_arm32.py`, #3624 `PackCheck.java:140,149` | `format_tests.rs`, `codegen_tests.rs` |
| CO-15 | Non-fused `VMLA`/`VMLS`/`VNMLA`/`VNMLS`; NaN operand order with DN = 0 | §4.6 | corpus |
| CO-16 | `VCVT`/`VCVTR` out of range sets IOC without IXC | §4.6 | corpus |
| CO-17 | `VMSR 0xFFFFFFFF` then `VMRS`: what the oracle and the engine read back | §4.6 | corpus |

## 8. Decoder origin

The decoder tables are written by hand from the ARM Architecture Reference Manual (ARMv7-A/R, and ARMv8-A for its
AArch32 additions). Nothing is derived from another decoder, so no third-party notice is needed: the repository's
copyright check (`scripts/check_copyright_headers.py`) allows only the maintainers' header in a contributor's change.
Tests check decodes against LLVM's disassembly of words `clang` assembled (`tests/int_vectors.txt`,
`tests/neon_vectors.txt`, made with `llvm-objdump`), and behaviour against the oracle (§7).
