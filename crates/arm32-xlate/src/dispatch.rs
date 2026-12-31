// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Control-flow, exit, poll, return-ring and HLE-stub code sequences emitted by `codegen.rs` (arm32.md §3.3, §3.5,
//! §5.2, §6.3, §6.6).
//!
//! Every helper preserves host `NZCV`, `x18`, `x24` and `sp`.

use arm32_core::{HaltReason, ItState};

use crate::emit_a64::{
    Emitter, Label, Shift, W14, W16, W17, W23, W25, X14, X16, X17, X19, X22, X25, X26, X27,
};

/// Offset of `GuestState::exit_stub` (`0x1A0`).
const OFF_EXIT_STUB: u32 = 0x1A0;
/// Offset of `GuestState::halt_req` (`0x1B0`).
const OFF_HALT_REQ: u32 = 0x1B0;

/// Emits `exit_common` at offset 0 of `CODE` (arm32.md §6.3) and pads to 16 bytes with zero words.
pub fn emit_exit_common(e: &mut Emitter) -> Label {
    let label = e.new_label();
    e.bind(label);
    debug_assert_eq!(e.offset_bytes(), 0);
    e.ldr(true, X26, X19, OFF_EXIT_STUB);
    e.br(X26);
    e.align_zero(16);
    label
}

/// Loads the exit word (`w16`, `w17`, `w25`, arm32.md §3.3) and branches to `exit_common`.
pub fn emit_halt(
    e: &mut Emitter,
    exit_common: Label,
    reason: HaltReason,
    info: u32,
    resume_key: u32,
    resume_it: ItState,
) {
    let pc = resume_key & !1;
    let thumb = resume_key & 1;
    let exit_word = (reason as u32) | (thumb << 8) | (u32::from(resume_it.0) << 16);
    e.mov_imm32(W16, pc);
    e.mov_imm32(W17, exit_word);
    e.mov_imm32(W25, info);
    emit_branch_exit(e, exit_common);
}

/// Branches to `exit_common` (offset 0). Past B's ±128 MiB it repeats `exit_common`'s two instructions instead,
/// which use only `x26`, scratch at every exit.
pub fn emit_branch_exit(e: &mut Emitter, exit_common: Label) {
    let far = e
        .label_offset(exit_common)
        .is_some_and(|off| e.offset_bytes() - off >= 1 << 27);
    if far {
        e.ldr(true, X26, X19, OFF_EXIT_STUB);
        e.br(X26);
    } else {
        e.b(exit_common);
    }
}

/// Halts with `Poll` (info = 0), resuming at the key held in `w16` (with bit 0 = thumb).
pub fn emit_poll_halt_key_in_w16(e: &mut Emitter, exit_common: Label) {
    e.mov_imm32(W25, 0);
    e.movz(false, W17, HaltReason::Poll as u16, 0);
    // bfi w17, w16, #8, #1
    e.bfm(false, W17, W16, 24, 0);
    // and w16, w16, #~1
    e.and_imm(false, W16, W16, 0xFFFF_FFFE).expect("valid mask");
    emit_branch_exit(e, exit_common);
}

/// Emits a flag-free poll point check (`ldr w17, [x19, #0x1B0]; cbnz w17, poll_stub`, arm32.md §3.5).
pub fn emit_poll_check(e: &mut Emitter, poll_stub: Label) {
    e.ldr(false, W17, X19, OFF_HALT_REQ);
    e.cbnz(false, W17, poll_stub);
}

/// Emits the call prefix that sets `lr = ret_key` and checks the poll point, for a call whose return address has no
/// block (a call at the end of `.text`): nothing is pushed, so the return misses the ring and goes through the
/// dispatcher. Preserves `w16` (for `CallIndirect`) and `NZCV`.
pub fn emit_call_set_lr(e: &mut Emitter, ret_key: u32, poll_stub: Label) {
    e.mov_imm32(W14, ret_key);
    emit_poll_check(e, poll_stub);
}

/// Emits the call prefix that sets `lr = ret_key`, checks the poll point, and pushes `(ret_key, ret_label)` onto the
/// return-address ring (arm32.md §5.2). Preserves `w16` (for `CallIndirect`) and `NZCV`.
pub fn emit_call_push_ring(e: &mut Emitter, ret_key: u32, ret_label: Label, poll_stub: Label) {
    emit_call_set_lr(e, ret_key, poll_stub);
    e.add_imm(false, W23, W23, 8);
    e.and_imm(false, W23, W23, 0x1F8).expect("valid mask");
    e.str_uxtw(true, X14, X22, W23);
    e.adr(X25, ret_label);
    e.add_imm(true, X17, X22, 0x200);
    e.str_uxtw(true, X25, X17, W23);
}

/// Emits the return-address ring check and branch for target key in `w16` (zero-extended in `x16`, arm32.md §5.2).
/// Falls through to `br x27` (dispatcher) on a miss. Preserves `NZCV`.
pub fn emit_return_ring(e: &mut Emitter, poll_stub: Label) {
    // A full ring can hit forever after wrap. Poll before consuming the prediction.
    emit_poll_check(e, poll_stub);
    let miss = e.new_label();
    e.ldr_uxtw(true, X17, X22, W23);
    e.eor_shifted(true, X17, X17, X16, Shift::Lsl, 0);
    e.cbnz(true, X17, miss);
    e.add_imm(true, X17, X22, 0x200);
    e.ldr_uxtw(true, X17, X17, W23);
    e.sub_imm(false, W23, W23, 8);
    e.and_imm(false, W23, W23, 0x1F8).expect("valid mask");
    e.br(X17);
    e.bind(miss);
    e.br(X27);
}

/// Dispatches to the target key in `w16` (zero-extended in `x16`) through the runtime dispatcher (`x27`).
pub fn emit_indirect_dispatch(e: &mut Emitter) {
    e.br(X27);
}

/// Emits an HLE exit stub (arm32.md §6.6).
pub fn emit_hle_stub(e: &mut Emitter, exit_common: Label, key: u32, id: u32) {
    emit_halt(e, exit_common, HaltReason::Hle, id, key, ItState::NONE);
}
