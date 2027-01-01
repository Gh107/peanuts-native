// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Block building (arm32.md §4.8): from one entry key, decode and lower until the block ends.
//!
//! A block ends:
//! - at a terminator: a branch, a write to the PC, `SVC`, `BKPT`, `UDF`, an undefined word, a fallback;
//! - after `max_insns` instructions (default 256, arm32.md §4.8);
//! - before an address that is a known entry of another block (`stop_at`);
//! - before an instruction that cannot be fetched.
//!
//! Inside an IT block a known entry does not end the block, since entry keys carry no ITSTATE (arm32.md §4.3), and a
//! block that must end there for another reason continues with `Halt Poll` and the next ITSTATE: the runtime finishes
//! the IT block in the interpreter.

use core::fmt;

use crate::decode::{DecodedInsn, next_it_state};
use crate::interp::CodeSource;
use crate::ir::{Block, Builder, Key, Terminator, VerifyError};
use crate::isa::ItState;
use crate::lower::{Step, lower_insn};
use crate::state::HaltReason;

/// The default block length (arm32.md §4.8).
pub const DEFAULT_MAX_INSNS: u32 = 256;

/// One built block and the guest instructions it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltBlock {
    pub block: Block,
    /// The instructions, in order. The last one may have ended the block.
    pub insns: Vec<DecodedInsn>,
    /// For each instruction, the index of the first body statement it added (its ops run from there to the next
    /// instruction's start). Codegen's reverse map (arm32.md §6.3) starts from it.
    pub starts: Vec<usize>,
}

/// Why a block could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    /// The entry instruction could not be fetched.
    Fetch { addr: u32 },
    /// A lowering bug: the verifier refused the block.
    Verify(VerifyError),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockError::Fetch { addr } => {
                write!(f, "cannot fetch the entry instruction at {addr:#010x}")
            }
            BlockError::Verify(e) => write!(f, "lowering produced an invalid block: {e}"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Builds the block entered at `entry` (bit 0 selects T32) with ITSTATE `entry_it`. Translated code always enters with
/// `entry_it` = 0; the interpreter may enter inside an IT block. `stop_at(key)` says whether `key` is a known entry of
/// another block. `max_insns` is at least 1.
pub fn build_block(
    code: &dyn CodeSource,
    entry: Key,
    entry_it: ItState,
    max_insns: u32,
    stop_at: &dyn Fn(Key) -> bool,
) -> Result<BuiltBlock, BlockError> {
    let thumb = entry & 1 != 0;
    let mut b = Builder::new(entry, entry_it);
    let mut addr = entry & !1;
    if !thumb && addr & 3 != 0 {
        return Err(BlockError::Fetch { addr });
    }
    let mut it = entry_it;
    let mut insns = Vec::new();
    let mut starts = Vec::new();
    let term = loop {
        let here = addr | u32::from(thumb);
        if !insns.is_empty()
            && (insns.len() as u32 >= max_insns.max(1) || (!it.in_it() && stop_at(here)))
        {
            break continue_at(here, it);
        }
        let insn = match fetch(code, addr, thumb, it) {
            Ok(i) => i,
            Err(fault_addr) => {
                if insns.is_empty() {
                    return Err(BlockError::Fetch { addr: fault_addr });
                }
                break continue_at(here, it);
            }
        };
        starts.push(b.body_len());
        insns.push(insn);
        match lower_insn(&mut b, &insn, it) {
            Step::End(t) => break t,
            Step::Next => {
                it = next_it_state(&insn, it);
                addr = insn.next_addr();
            }
        }
    };
    let block = b.finish(term).map_err(BlockError::Verify)?;
    Ok(BuiltBlock {
        block,
        insns,
        starts,
    })
}

/// Going on at `next` from the end of a block: a jump, or inside an IT block a `Poll` halt that resumes there.
fn continue_at(next: Key, it: ItState) -> Terminator {
    if it.in_it() {
        Terminator::Halt {
            reason: HaltReason::Poll,
            info: 0,
            resume: next,
            resume_it: it,
        }
    } else {
        Terminator::Jump(next)
    }
}

/// Decodes the instruction at `addr`, or returns the failing halfword/word address if it cannot be fetched.
pub(crate) fn fetch(
    code: &dyn CodeSource,
    addr: u32,
    thumb: bool,
    it: ItState,
) -> Result<DecodedInsn, u32> {
    use crate::decode::{decode_a32, decode_t32, t32::is_32bit};
    if thumb {
        let hw0 = code.fetch16(addr).ok_or(addr)?;
        let hw1 = if is_32bit(hw0) {
            code.fetch16(addr.wrapping_add(2))
                .ok_or(addr.wrapping_add(2))?
        } else {
            0
        };
        Ok(decode_t32(hw0, hw1, addr, it))
    } else {
        let w = code.fetch32(addr).ok_or_else(|| {
            if code.fetch16(addr).is_some() {
                addr.wrapping_add(2)
            } else {
                addr
            }
        })?;
        Ok(decode_a32(w, addr))
    }
}
