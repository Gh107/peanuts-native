# Command IR: Schema, Generator and Rust View

Every NVN command-buffer call the host records becomes one record in guest command memory: an 8-byte header `{uint32 op; uint32 size}` (size includes the header, a multiple of 8) followed by the op's payload. `hle_nvn.c` writes the records, the Vulkan replay (`vka_exec.c exec()`) walks them per submission, the frame capture (`rt-vk-backend diag/host/capture.rs`, `crates/rt-nvn/src/capture.rs`) stores them with relocations, and `nxreplay` (`rt-vk-backend diag/host/frame_replay.rs`) replays them. Since schema version 1 the op numbers and payload layouts have one source; the capture walk (`crates/rt-nvn/src/capture.rs`: `cap_rec_fields`, `cap_layout`) is still kept by hand beside it.

## The schema: `engine/gfx/nvn/ir/ops.toml`

| Section | What it holds |
|---|---|
| `schema_version` | The record format's version. Captures write it (`ir_schema` in the header); `nxreplay` refuses a capture of another version (exit 2) |
| `[[ctype]]` | The host types a payload may name besides fixed-width integers and `float`: host pointers (`kind = "ptr"`: `tex_t *`, `prog_t *`, `sync_t *`, `dpool_t *`, an event word) and opaque structs (`view_t`, `NVNcopyRegion`, `NVNbufferRange`, ...) with their size, alignment and Rust stand-in |
| `[[const]]` | Named values a payload uses (`DISCARD_COLOR` / `DISCARD_DS`, the `DLSS_*` slots) |
| `[[payload]]` | Every payload struct, its fields in C order (`name: type`, `name: type[n]`, `name: type[n][m]`, `name: uint8_t[]` for a trailing byte array) and its note |
| `[[op]]` | Every op: `name`, `id`, `payload`, `record` (how long its record is) and `effects` |

### Rules

- An op's `id` is never changed or reused; a new op goes at the end with the next id. The generator refuses ids out of order.
- A change to an existing payload (a field added, moved or retyped) bumps `schema_version`. A new op alone does not (older captures stay valid, a new capture fails on an older replayer at the first unknown op).
- A new op needs a consumer: a reader in the replay, the capture walk (`crates/rt-nvn/src/capture.rs`, which refuses ops it does not know; its test fails for an op or a pointer field without a case).

### Record lengths (`record`)

| Value | The record is | Ops |
|---|---|---|
| `fixed` | header + payload, rounded up to 8 | most |
| `snap` | header + payload rounded up to 8, then a `tex_t` snapshot per texture the record names (`copied` in `crates/rt-nvn/src/record/targets.rs`) | `SET_RT`, `COPY_B2T`, `COPY_T2B`, `COPY_T2T`, `CLEAR_TEX`, `DLSS` |
| `count:<field>` | header + payload up to `<field>`, then `n` elements of it (`crates/rt-nvn/src/record/binds.rs`) | `BIND_VATTR`, `BIND_VSTREAM`, `BIND_VBUF`, `BIND_TEX`, `BIND_SAMP`, `BIND_IMG`, `PUSH_CONST` |
| `prefix:<field>` | stops before `<field>` when the rest would be zero; readers zero the rest | `DRAW`, `DRAW_IDX` (before `ind`), `BIND_TEX1` (before `tbase`) |
| `bytes:<field>` | header + payload up to `<field>`, then the data's bytes | `UPDATE_UB`, `BIND_STATE` |

The size matters: games size command heaps by `nvnCommandBufferGetCommandMemoryUsed`, so records stay as short as the real driver's commands (see the notes on `p_bind_state`, `p_bind_tex1` and `p_draw` in the schema).

### Effects (`effects`)

| Effect | Meaning | Examples |
|---|---|---|
| `cpu_visible` | The CPU may see what the op does | `SIGNAL_EVENT`, `REPORT_COUNTER`, `COPY_B2B`, `COPY_T2B`, `DISPATCH`, `FENCE_SYNC` |
| `gpu_wait` | The GPU waits for something | `WAIT_EVENT`, `WAIT_SYNC` |
| `rt_change` | The render targets change | `SET_RT` |
| `reads` / `writes` | GPU memory or images read / written | draws, copies, clears |
| `control` | The record stream continues elsewhere | `END`, `JUMP`, `CALL` |
| `barrier` | Orders GPU work | `BARRIER` |
| `hint` | No effect on what is rendered | `DISCARD`, `TILED_CACHE` |

An op with no effect only sets state for later draws.

## The generator: `crates/nvn-ir-gen`

```sh
cargo run --manifest-path crates/Cargo.toml -p nvn-ir-gen            # writes both files
cargo run --manifest-path crates/Cargo.toml -p nvn-ir-gen -- --check # writes nothing, exit 1 when one is stale
```

It computes each payload's layout with the C rules (a field at its alignment, the struct rounded up to its largest alignment) and writes:

- `engine/gfx/nvn/ir/nvn_ir_gen.h`: `IR_SCHEMA_VERSION`, the op enum (`OP_END` .. `OP_COUNT_`), the payload structs, a `_Static_assert` on every payload's size and every field's offset, the `NVN_IR_*` effect bits with `nvn_ir_op_flags(op)`, and `nvn_ir_op_min_size(op)` (the shortest valid record). `nvn_obj.h` includes it after the host types it names; the readers' helpers (`draw_rec`, `bind_rec`, `vbuf_rec`, `bind_buf_rec`) stay in `nvn_obj.h`.
- `crates/rt-ir/src/gen.rs`: the same ops, effects and payloads as `#[repr(C)]` Rust types with the same size and offset asserts. Host pointers are opaque `u64` object references. Tables: `OP_NAMES`, `OP_FLAGS`, `OP_MIN_SIZE`, `OP_PAYLOAD`, `OP_RECORD`, `PTR_FIELDS` (every host pointer field: what the capture walk must relocate; not yet cross-checked against `cap_rec_fields`).

The `nvn-ir-gen` tests fail while either written file differs from what the schema gives, and they pin the sizes the capture format depends on.

Checked when the schema replaced the hand-written enum and structs: the generated asserts compiled against the previous hand-written `nvn_obj.h` (NDK clang, AArch64) for all 44 payloads and all 60 op numbers, so every record keeps its bytes.

## The Rust view: `crates/rt-ir`

- `segment_records(bytes)`: the records of one segment up to its `END` or `JUMP`, each checked against its op's shortest size.
- `SubmissionView::new(handles, segments).ops()`: one submission walked as the replay walks it: `JUMP` continues in its target, `CALL` runs the named handle up to its `END` and returns (at most 16 deep), the `END` of a submitted handle ends it. Where the replay logs and goes on (a CALL nested too deep, an unknown handle), the view stops with an error. `Segments` resolves a handle to its bytes (guest memory in the recording process, a table in a capture or a test).
- `Record::read::<T>()` copies the payload (a short record reads zeros past its end, as the C readers do); `Record::get::<T>()` gives a reference in place when the record holds the whole type and is aligned.
- The view never dereferences a host pointer. Facts about textures and programs come from the C side through a resolver (Phase 1).
