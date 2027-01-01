// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Interpreter tests: small programs run through decode, lowering and `interp::run`, checked against values worked out
// from the ARM pseudocode. The words were made by clang (-march=armv8-a) and checked with llvm-objdump; the two
// branches the assembler left to a relocation (`blx` in `interworking_call`, `bl` in `call_and_return`) are resolved
// by hand and say so. The corner cases: 0 - 0, 0x8000_0000 - 1, INT_MIN / -1 and
// shifts by 0, 31, 32 and 33.

use arm32_core::interp::{FlatMemory, run};
use arm32_core::{GuestState, HaltReason};

const CODE: u32 = 0x1000;
const DATA: u32 = 0x3000;
const STACK: u32 = 0x1_0000;
const SVC0: u32 = 0xEF00_0000;

const N: u32 = 1 << 31;
const Z: u32 = 1 << 30;
const C: u32 = 1 << 29;
const V: u32 = 1 << 28;
const Q: u32 = 1 << 27;

struct Run {
    s: GuestState,
    m: FlatMemory,
    halt: HaltReason,
}

fn machine() -> (GuestState, FlatMemory) {
    let mut s = GuestState::new();
    s.r[13] = STACK;
    s.r[15] = CODE;
    (s, FlatMemory::new(CODE, (STACK - CODE) as usize))
}

fn go(mut s: GuestState, mut m: FlatMemory) -> Run {
    let code = m.clone();
    let halt = run(&mut s, &mut m, &code, 1000);
    Run { s, m, halt }
}

/// A32 `words` at `CODE`, then `svc #0`.
fn a32(words: &[u32], setup: impl FnOnce(&mut GuestState, &mut FlatMemory)) -> Run {
    let (mut s, mut m) = machine();
    let mut prog = words.to_vec();
    prog.push(SVC0);
    m.put_words(CODE, &prog);
    setup(&mut s, &mut m);
    go(s, m)
}

/// T32 bytes at `CODE`.
fn t32(bytes: &[u8], setup: impl FnOnce(&mut GuestState, &mut FlatMemory)) -> Run {
    let (mut s, mut m) = machine();
    s.thumb = 1;
    m.write_bytes(CODE, bytes);
    setup(&mut s, &mut m);
    go(s, m)
}

trait WriteBytes {
    fn write_bytes(&mut self, addr: u32, bytes: &[u8]);
}

impl WriteBytes for FlatMemory {
    fn write_bytes(&mut self, addr: u32, bytes: &[u8]) {
        let i = (addr - self.base) as usize;
        self.bytes[i..i + bytes.len()].copy_from_slice(bytes);
    }
}

fn svc(r: &Run, imm: u32) {
    assert_eq!(
        r.halt,
        HaltReason::Svc,
        "halted with {:?} at {:#x}",
        r.halt,
        r.s.r[15]
    );
    assert_eq!(r.s.halt_info, imm);
}

/// One A32 instruction from `r1`, `r2` (and `r3`) with flags `nzcv`; gives `r0` and the flags.
fn alu(word: u32, regs: [u32; 3], nzcv: u32) -> (u32, u32) {
    let r = a32(&[word], |s, _| {
        s.r[1] = regs[0];
        s.r[2] = regs[1];
        s.r[3] = regs[2];
        s.nzcv = nzcv;
    });
    svc(&r, 0);
    (r.s.r[0], r.s.nzcv)
}

#[test]
fn subtraction_corners() {
    // subs r0, r1, r2: 0 - 0 sets Z and C (no borrow)
    assert_eq!(alu(0xE051_0002, [0, 0, 0], 0), (0, Z | C));
    // subs r0, r1, #1: 0x8000_0000 - 1 overflows
    assert_eq!(alu(0xE251_0001, [N, 0, 0], 0), (0x7FFF_FFFF, C | V));
    assert_eq!(alu(0xE051_0002, [1, 2, 0], 0), (0xFFFF_FFFF, N));
}

#[test]
fn division_corners() {
    // sdiv r0, r1, r2: INT_MIN / -1 = INT_MIN; and division by 0 gives 0
    assert_eq!(alu(0xE710_F211, [N, u32::MAX, 0], 0).0, N);
    assert_eq!(alu(0xE710_F211, [7, 0, 0], 0).0, 0);
    assert_eq!(
        alu(0xE710_F211, [(-7i32) as u32, 2, 0], 0).0,
        (-3i32) as u32
    );
    // udiv r0, r1, r2
    assert_eq!(alu(0xE730_F211, [7, 0, 0], 0).0, 0);
    assert_eq!(alu(0xE730_F211, [u32::MAX, 2, 0], 0).0, 0x7FFF_FFFF);
}

/// Register shifts by 0, 31, 32 and 33 (arm32.md §4.4), from flags C and V set: V never changes.
#[test]
fn register_shift_corners() {
    let x = 0x8000_0001;
    let lsls = 0xE1B0_0211;
    let lsrs = 0xE1B0_0231;
    let asrs = 0xE1B0_0251;
    let rors = 0xE1B0_0271;
    let cv = C | V;
    assert_eq!(alu(lsls, [x, 0, 0], cv), (x, N | C | V));
    assert_eq!(alu(lsls, [x, 0, 0], V), (x, N | V));
    assert_eq!(alu(lsls, [x, 31, 0], cv), (N, N | V));
    assert_eq!(alu(lsls, [x, 32, 0], cv), (0, Z | C | V));
    assert_eq!(alu(lsls, [x, 33, 0], cv), (0, Z | V));
    // only the bottom byte of the amount counts
    assert_eq!(alu(lsls, [x, 0x100, 0], cv), (x, N | C | V));
    assert_eq!(alu(lsrs, [x, 31, 0], 0), (1, 0));
    assert_eq!(alu(lsrs, [x, 32, 0], cv), (0, Z | C | V));
    assert_eq!(alu(lsrs, [x, 33, 0], cv), (0, Z | V));
    assert_eq!(alu(asrs, [x, 31, 0], 0), (u32::MAX, N));
    assert_eq!(alu(asrs, [x, 32, 0], 0), (u32::MAX, N | C));
    assert_eq!(alu(asrs, [x, 33, 0], 0), (u32::MAX, N | C));
    assert_eq!(alu(asrs, [1, 33, 0], cv), (0, Z | V));
    assert_eq!(alu(rors, [x, 0, 0], 0), (x, N));
    assert_eq!(alu(rors, [x, 31, 0], 0), (3, 0));
    assert_eq!(alu(rors, [x, 32, 0], 0), (x, N | C));
    assert_eq!(alu(rors, [x, 33, 0], 0), (0xC000_0000, N | C));
}

#[test]
fn immediate_shift_corners() {
    let x = 0x8000_0001;
    assert_eq!(alu(0xE1B0_0021, [x, 0, 0], V), (0, Z | C | V)); // lsrs #32
    assert_eq!(alu(0xE1B0_0041, [x, 0, 0], V), (u32::MAX, N | C | V)); // asrs #32
    assert_eq!(alu(0xE1B0_0061, [x, 0, 0], C), (0xC000_0000, N | C)); // rrxs, C in
    assert_eq!(alu(0xE1B0_0061, [2, 0, 0], 0), (1, 0)); // rrxs, C out = bit 0
}

/// ADCS, SBCS, RSBS and RSCS, C = NOT borrow (arm32.md §4.2).
#[test]
fn carry_chains() {
    assert_eq!(alu(0xE0B1_0002, [u32::MAX, 0, 0], C), (0, Z | C)); // adcs
    assert_eq!(alu(0xE0B1_0002, [0x7FFF_FFFF, 0, 0], C), (N, N | V));
    assert_eq!(alu(0xE0D1_0002, [0, 0, 0], 0), (u32::MAX, N)); // sbcs: 0 - 0 - 1
    assert_eq!(alu(0xE0D1_0002, [5, 3, 0], C), (2, C));
    assert_eq!(alu(0xE071_0002, [1, 0, 0], 0), (u32::MAX, N)); // rsbs r0, r1, r2 = r2 - r1
    assert_eq!(alu(0xE0F1_0002, [0, 5, 0], 0), (4, C)); // rscs: 5 - 0 - 1
    assert_eq!(alu(0xE0F1_0002, [0, 5, 0], C), (5, C));
}

/// MULS sets N and Z only (arm32.md §4.4).
#[test]
fn muls_keeps_c_and_v() {
    assert_eq!(alu(0xE010_0291, [0, 9, 0], C | V), (0, Z | C | V));
    assert_eq!(alu(0xE010_0291, [N, 1, 0], 0), (N, N));
}

#[test]
fn bit_operations() {
    assert_eq!(alu(0xE16F_0F11, [0x0001_0000, 0, 0], 0).0, 15); // clz
    assert_eq!(alu(0xE16F_0F11, [0, 0, 0], 0).0, 32);
    assert_eq!(alu(0xE6FF_0F31, [1, 0, 0], 0).0, N); // rbit
    assert_eq!(alu(0xE6BF_0FB1, [0x1122_3344, 0, 0], 0).0, 0x2211_4433); // rev16
    assert_eq!(alu(0xE7A7_0251, [0x0000_0F80, 0, 0], 0).0, 0xFFFF_FFF8); // sbfx r0, r1, #4, #8
    let bfi = a32(&[0xE7CB_0211], |s, _| {
        s.r[0] = u32::MAX;
        s.r[1] = 0xAB;
    }); // bfi r0, r1, #4, #8
    assert_eq!(bfi.s.r[0], 0xFFFF_FABF);
    assert_eq!(
        alu(0xE681_0852, [0x1111_2222, 0x3333_4444, 0], 0).0,
        0x1111_3333
    ); // pkhtb ... asr #16
    // sxtab16 r0, r1, r2, ror #8: each halfword on its own
    assert_eq!(
        alu(0xE681_0472, [0x0001_0002, 0x80FF_7F01, 0], 0).0,
        0xFF81_0081
    );
}

#[test]
fn multiplies() {
    let umull = a32(&[0xE081_0392], |s, _| {
        s.r[2] = u32::MAX;
        s.r[3] = 2;
    });
    assert_eq!((umull.s.r[0], umull.s.r[1]), (0xFFFF_FFFE, 1));
    let smlal = a32(&[0xE0E1_0392], |s, _| {
        s.r[0] = 1;
        s.r[2] = u32::MAX;
        s.r[3] = 1;
    });
    assert_eq!((smlal.s.r[0], smlal.s.r[1]), (0, 0));
    // smmulr: 3 × INT_MIN = -0x1_8000_0000, rounded high word -1
    assert_eq!(alu(0xE750_F231, [3, N, 0], 0).0, u32::MAX);
    // smladx: swap r2's halves, 3*4 + 2*5 + 10
    assert_eq!(alu(0xE700_3231, [0x0002_0003, 0x0004_0005, 10], 0).0, 32);
    // smulwt: (65536 * 3) >> 16
    assert_eq!(alu(0xE120_02E1, [0x0001_0000, 0x0003_0000, 0], 0).0, 3);
    // usada8: 3 + 1 + 1 + 3 + 100
    assert_eq!(alu(0xE780_3211, [0x0102_0304, 0x0403_0201, 100], 0).0, 108);
}

#[test]
fn saturation_sets_q() {
    let q = |word, regs: [u32; 3]| {
        let r = a32(&[word], |s, _| {
            s.r[1] = regs[0];
            s.r[2] = regs[1];
            s.r[3] = regs[2];
        });
        (r.s.r[0], r.s.qge & Q != 0)
    };
    assert_eq!(q(0xE6A7_0011, [300, 0, 0]), (127, true)); // ssat r0, #8, r1
    assert_eq!(
        q(0xE6A7_0011, [(-5i32) as u32, 0, 0]),
        ((-5i32) as u32, false)
    );
    assert_eq!(q(0xE102_0051, [0x7FFF_FFFF, 1, 0]), (0x7FFF_FFFF, true)); // qadd
    assert_eq!(q(0xE102_0051, [1, 2, 0]), (3, false));
    assert_eq!(q(0xE162_0051, [0, 0x4000_0000, 0]), (0x8000_0001, true)); // qdsub
    assert_eq!(q(0xE6E4_0F31, [0xFFFF_0020, 0, 0]), (0x0000_000F, true)); // usat16 r0, #4, r1
    // smlabb overflow: 2^30 + 0x7FFF_FFFF
    assert_eq!(
        q(0xE100_3281, [0x8000, 0x8000, 0x7FFF_FFFF]),
        (0xBFFF_FFFF, true)
    );
    // Q is sticky
    let r = a32(&[0xE102_0051], |s, _| s.qge = Q);
    assert_ne!(r.s.qge & Q, 0);
}

#[test]
fn parallel_and_sel() {
    // uadd8 then sel r3, r4, r5
    let r = a32(&[0xE651_0F92, 0xE684_3FB5], |s, _| {
        s.r[1] = 0x80FF_0001;
        s.r[2] = 0x8001_0001;
        s.r[4] = 0xAAAA_AAAA;
        s.r[5] = 0x5555_5555;
        s.qge = Q;
    });
    assert_eq!(r.s.r[0], 0x0000_0002);
    assert_eq!(r.s.qge, Q | 0x000C_0000);
    assert_eq!(r.s.r[3], 0xAAAA_5555);
    assert_eq!(
        alu(0xE631_0F12, [0x7FFF_8000, 0x0001_8000, 0], 0).0,
        0x4000_8000
    ); // shadd16
    assert_eq!(
        alu(0xE661_0FF2, [0x10FF_0005, 0x2001_0003, 0], 0).0,
        0x00FE_0002
    ); // uqsub8
}

#[test]
fn loads_and_stores() {
    // ldrsh r0, [r1, #-2]
    let r = a32(&[0xE151_00F2], |s, m| {
        s.r[1] = DATA + 2;
        m.put_halfwords(DATA, &[0x8001]);
    });
    assert_eq!(r.s.r[0], 0xFFFF_8001);
    // strb r1, [r0, r2, lsl #2]
    let r = a32(&[0xE7C0_1102], |s, _| {
        s.r[0] = DATA;
        s.r[1] = 0x1234_56AB;
        s.r[2] = 1;
    });
    assert_eq!(r.m.word(DATA + 4), 0xAB);
    // stmdb r0!, {r1, r2} then ldmib r0, {r3, r4}
    let r = a32(&[0xE920_0006, 0xE990_0018], |s, m| {
        s.r[0] = DATA + 0x10;
        s.r[1] = 11;
        s.r[2] = 22;
        m.put_words(DATA + 0x10, &[33]);
    });
    assert_eq!((r.m.word(DATA + 8), r.m.word(DATA + 0xC)), (11, 22));
    assert_eq!(r.s.r[0], DATA + 8);
    assert_eq!((r.s.r[3], r.s.r[4]), (22, 33));
    // ldrd r2, r3, [r0, #8]! then strd r2, r3, [r0], #-8
    let r = a32(&[0xE1E0_20D8, 0xE040_20F8], |s, m| {
        s.r[0] = DATA;
        m.put_words(DATA + 8, &[0xAAAA, 0xBBBB]);
    });
    assert_eq!((r.s.r[2], r.s.r[3]), (0xAAAA, 0xBBBB));
    assert_eq!(r.s.r[0], DATA);
    // push {r0, sp}: the word stored for SP is UNKNOWN; this engine stores SP's value before the instruction
    let r = a32(&[0xE92D_2001], |s, _| {
        s.r[0] = 0x1234;
        s.r[13] = DATA + 0x10;
    });
    assert_eq!(
        (r.m.word(DATA + 8), r.m.word(DATA + 0xC)),
        (0x1234, DATA + 0x10)
    );
    assert_eq!(r.s.r[13], DATA + 8);
    // stm r1!, {r0, r1} in T32: the same for r1
    let r = t32(&0xC103u16.to_le_bytes(), |s, _| {
        s.r[0] = 0x5678;
        s.r[1] = DATA;
    });
    assert_eq!((r.m.word(DATA), r.m.word(DATA + 4)), (0x5678, DATA));
    assert_eq!(r.s.r[1], DATA + 8);
}

#[test]
fn exclusives() {
    // ldrex r1, [r0]; strex r2, r3, [r0]; strex r4, r3, [r0]
    let r = a32(&[0xE190_1F9F, 0xE180_2F93, 0xE180_4F93], |s, m| {
        s.r[0] = DATA;
        s.r[3] = 99;
        m.put_words(DATA, &[7]);
    });
    assert_eq!(r.s.r[1], 7);
    assert_eq!(r.s.r[2], 0, "the first store succeeds");
    assert_eq!(r.s.r[4], 1, "the monitor is closed after it");
    assert_eq!(r.m.word(DATA), 99);
    // a store with no load before it fails and writes nothing
    let r = a32(&[0xE180_2F93], |s, m| {
        s.r[0] = DATA;
        s.r[3] = 99;
        m.put_words(DATA, &[7]);
    });
    assert_eq!((r.s.r[2], r.m.word(DATA)), (1, 7));
    // exclusives keep their alignment faults
    let r = a32(&[0xE190_1F9F], |s, _| s.r[0] = DATA + 2);
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!((r.s.halt_info, r.s.r[15]), (DATA + 2, CODE));
}

#[test]
fn faults_leave_the_state_before_the_instruction() {
    // ldr r0, [r1] from outside memory
    let r = a32(&[0xE591_0000], |s, _| {
        s.r[0] = 5;
        s.r[1] = 0x9000_0000;
    });
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!((r.s.halt_info, r.s.r[15], r.s.r[0]), (0x9000_0000, CODE, 5));
}

#[test]
fn svc_and_system_registers() {
    let r = a32(&[0xEF00_0042], |_, _| {});
    svc(&r, 0x42);
    assert_eq!((r.s.r[15], r.s.thumb), (CODE + 4, 0));
    // mrc TPIDRURO; mcr TPIDRURW from r1; mrc TPIDRURW into r2
    let r = a32(&[0xEE1D_0F70, 0xEE0D_1F50, 0xEE1D_2F50], |s, _| {
        s.tpidruro = 0xABCD;
        s.r[1] = 0x1234;
    });
    assert_eq!((r.s.r[0], r.s.tpidrurw, r.s.r[2]), (0xABCD, 0x1234, 0x1234));
    // mrrc p15, 1, r0, r1, c14: (1000 × 2.0) - 100
    let r = a32(&[0xEC51_0F1E], |s, m| {
        m.ticks = 1000;
        s.cnt_scale = 2 << 32;
        s.cnt_offset = 100;
    });
    assert_eq!((r.s.r[0], r.s.r[1]), (1900, 0));
}

#[test]
fn conditional_execution() {
    // addeq r0, r0, #1
    let eq = a32(&[0x0280_0001], |s, _| s.nzcv = Z);
    let ne = a32(&[0x0280_0001], |_, _| {});
    assert_eq!((eq.s.r[0], ne.s.r[0]), (1, 0));
}

#[test]
fn loop_until_done() {
    let r = a32(
        &[
            0xE3A0_0000,
            0xE280_0001,
            0xE350_000A,
            0x1AFF_FFFC,
            0xEF00_0002,
        ],
        |_, _| {},
    );
    svc(&r, 2);
    assert_eq!(r.s.r[0], 10);
}

#[test]
fn budget_ends_in_poll() {
    let (mut s, mut m) = machine();
    m.put_words(CODE, &[0xEAFF_FFFE]); // b .
    let code = m.clone();
    assert_eq!(run(&mut s, &mut m, &code, 5), HaltReason::Poll);
    assert_eq!((s.r[15], s.halt_reason), (CODE, HaltReason::Poll as u32));
}

/// push {r4, lr}; mov r4, #3; bl g; add r0, r0, r4; pop {r4, pc}; g: mov r0, #39; bx lr. The `bl` is resolved by
/// hand (`EB000001`: +0x14 from 8).
#[test]
fn call_and_return() {
    let (mut s, mut m) = machine();
    m.put_words(
        CODE,
        &[
            0xE92D_4010,
            0xE3A0_4003,
            0xEB00_0001,
            0xE080_0004,
            0xE8BD_8010,
            0xE3A0_0027,
            0xE12F_FF1E,
        ],
    );
    m.put_words(CODE + 0x100, &[0xEF00_0005]);
    s.r[4] = 0x77;
    s.r[14] = CODE + 0x100;
    let r = go(s, m);
    svc(&r, 5);
    assert_eq!((r.s.r[0], r.s.r[4], r.s.r[13]), (42, 0x77, STACK));
}

/// blx f (to T32, resolved by hand: `FA000000`); svc #1; f: movs r0, #7; bx lr.
#[test]
fn interworking_call() {
    let (mut s, mut m) = machine();
    m.put_words(CODE, &[0xFA00_0000, 0xEF00_0001]);
    m.put_halfwords(CODE + 8, &[0x2007, 0x4770]);
    s.r[0] = 1;
    let r = go(s, m);
    svc(&r, 1);
    assert_eq!((r.s.r[0], r.s.thumb, r.s.r[15]), (7, 0, CODE + 8));
}

/// ldr pc, [r0] loads a T32 address: bit 0 switches the instruction set (arm32.md §4.3).
#[test]
fn pc_load_interworks() {
    let (mut s, mut m) = machine();
    m.put_words(CODE, &[0xE590_F000]);
    m.put_halfwords(0x2000, &[0xDF09]); // svc #9
    m.put_words(DATA, &[0x2001]);
    s.r[0] = DATA;
    let r = go(s, m);
    svc(&r, 9);
    assert_eq!((r.s.thumb, r.s.r[15]), (1, 0x2002));
}

/// cmp r0, #0; ite eq; moveq r1, #1; movne r1, #2; svc #0
#[test]
fn t32_it_block() {
    let prog = [0x00, 0x28, 0x0C, 0xBF, 0x01, 0x21, 0x02, 0x21, 0x00, 0xDF];
    let zero = t32(&prog, |_, _| {});
    svc(&zero, 0);
    assert_eq!((zero.s.r[1], zero.s.it_state), (1, 0));
    let five = t32(&prog, |s, _| s.r[0] = 5);
    assert_eq!(five.s.r[1], 2);
}

/// itt ne; addne r1, #1; svcne #3; movs r2, #9; svc #0
#[test]
fn t32_svc_in_it_block() {
    let prog = [0x1C, 0xBF, 0x01, 0x31, 0x03, 0xDF, 0x09, 0x22, 0x00, 0xDF];
    let taken = t32(&prog, |_, _| {});
    svc(&taken, 3);
    assert_eq!(
        (taken.s.r[1], taken.s.r[15], taken.s.it_state),
        (1, CODE + 6, 0)
    );
    let skipped = t32(&prog, |s, _| s.nzcv = Z);
    svc(&skipped, 0);
    assert_eq!((skipped.s.r[1], skipped.s.r[2]), (0, 9));
    // ittt ne; svcne #3; addne r1, #1; movne r2, #9; svc #0: the halt resumes inside the IT block
    let mid = [0x1E, 0xBF, 0x03, 0xDF, 0x01, 0x31, 0x09, 0x22, 0x00, 0xDF];
    let first = t32(&mid, |_, _| {});
    svc(&first, 3);
    assert_eq!(first.s.r[15], CODE + 4);
    assert_ne!(first.s.it_state, 0);
    let second = go(first.s, first.m);
    svc(&second, 0);
    assert_eq!((second.s.r[1], second.s.r[2]), (1, 9));
}

/// cbz r0, 1f; movs r1, #5; 1: svc #0
#[test]
fn t32_cbz() {
    let prog = [0x00, 0xB1, 0x05, 0x21, 0x00, 0xDF];
    assert_eq!(t32(&prog, |_, _| {}).s.r[1], 0);
    assert_eq!(t32(&prog, |s, _| s.r[0] = 1).s.r[1], 5);
}

/// adr r0, lit; ldr r1, lit; svc #0; nop; lit: .word 0x12345678
#[test]
fn t32_literals() {
    let prog = [
        0x01, 0xA0, 0x01, 0x49, 0x00, 0xDF, 0x00, 0xBF, 0x78, 0x56, 0x34, 0x12,
    ];
    let r = t32(&prog, |_, _| {});
    assert_eq!((r.s.r[0], r.s.r[1]), (CODE + 8, 0x1234_5678));
}

/// tbb [pc, r0] with the table 1, 3: case 0 sets r1 = 10, case 1 sets r1 = 11.
#[test]
fn t32_table_branch() {
    let prog = [
        0xDF, 0xE8, 0x00, 0xF0, 0x01, 0x03, 0x0A, 0x21, 0x00, 0xDF, 0x0B, 0x21, 0x00, 0xDF,
    ];
    assert_eq!(t32(&prog, |_, _| {}).s.r[1], 10);
    assert_eq!(t32(&prog, |s, _| s.r[0] = 1).s.r[1], 11);
}

/// Decoding, lowering and running every pseudo-random word never panics, and every stop is a halt arm32.md §2.2 names.
#[test]
fn random_programs_halt_cleanly() {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u32
    };
    for i in 0..2_000 {
        let (mut s, mut m) = machine();
        let words: Vec<u32> = (0..64).map(|_| next()).collect();
        m.put_words(CODE, &words);
        for reg in &mut s.r[..13] {
            *reg = DATA + 4 * (next() % 64);
        }
        s.thumb = (i % 2) as u8;
        let code = m.clone();
        let halt = run(&mut s, &mut m, &code, 200);
        assert_ne!(halt, HaltReason::None);
        assert_eq!(s.halt_reason, halt as u32);
    }
}

// ---- blocks against single steps ----

use arm32_core::ItState;
use arm32_core::block::build_block;
use arm32_core::interp::{Flow, exec_block};

/// Runs from `s` block by block, `max` instructions a block at most, as translated code would. A fault, an invalid
/// key or an unfetchable entry hands over to the interpreter from the start of that block, with state and memory as
/// they were there, as the runtime does.
fn run_blocks(s: &mut GuestState, m: &mut FlatMemory, code: &FlatMemory, max: u32) -> HaltReason {
    for _ in 0..10_000 {
        let entry = s.r[15] | u32::from(s.thumb);
        let it = ItState(s.it_state);
        let Ok(built) = build_block(code, entry, it, max, &|_| false) else {
            return run(s, m, code, 1);
        };
        let (before, mem_before) = (s.clone(), m.clone());
        let resume = |s: &mut GuestState, key: u32, it: ItState| {
            s.thumb = (key & 1) as u8;
            s.r[15] = key & !1;
            s.it_state = it.0;
        };
        match exec_block(s, m, &built.block) {
            Flow::Goto { key, it } if key & 3 != 2 => resume(s, key, it),
            Flow::Halt {
                reason: HaltReason::Poll,
                resume: key,
                resume_it,
                ..
            } => resume(s, key, resume_it),
            Flow::Halt {
                reason,
                info,
                resume: key,
                resume_it,
            } => {
                resume(s, key, resume_it);
                s.halt_reason = reason as u32;
                s.halt_info = info;
                return reason;
            }
            Flow::Goto { .. } | Flow::Fault(_) => {
                *s = before;
                *m = mem_before;
                return run(s, m, code, 10_000);
            }
        }
    }
    HaltReason::Poll
}

/// Random programs run block by block, at three block lengths, end in exactly the state and memory that single steps
/// give (arm32.md §4.9: one semantic definition).
#[test]
fn blocks_match_single_steps() {
    let mut x: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u32
    };
    let (mut compared, mut long) = (0, 0);
    for i in 0..3_000 {
        let (mut s, mut m) = machine();
        // a mix of random words and common straight-line forms, so runs get past the first few words
        let common = [
            0xE091_0002u32, // adds r0, r1, r2
            0xE0B1_0002,    // adcs r0, r1, r2
            0xE1B0_0251,    // asrs r0, r1, r2
            0xE590_1000,    // ldr r1, [r0]
            0xE580_2004,    // str r2, [r0, #4]
            0x0280_0001,    // addeq r0, r0, #1
            0xE150_0001,    // cmp r0, r1
            0xE6A7_0011,    // ssat r0, #8, r1
        ];
        let words: Vec<u32> = (0..64)
            .map(|_| {
                let w = next();
                if w % 3 == 0 {
                    w
                } else {
                    common[(w >> 8) as usize % common.len()]
                }
            })
            .collect();
        m.put_words(CODE, &words);
        for reg in &mut s.r[..13] {
            *reg = DATA + 4 * (next() % 64);
        }
        s.nzcv = next() & 0xF000_0000;
        s.thumb = (i % 2) as u8;
        let code = m.clone();
        let (mut s1, mut m1) = (s.clone(), m.clone());
        let halt = run(&mut s1, &mut m1, &code, 500);
        if halt == HaltReason::Poll {
            continue;
        }
        for max in [1, 3, 256] {
            let (mut s2, mut m2) = (s.clone(), m.clone());
            let halt2 = run_blocks(&mut s2, &mut m2, &code, max);
            assert_eq!(halt2, halt, "program {i}, blocks of {max}");
            assert_eq!(s2, s1, "program {i}, blocks of {max}");
            assert_eq!(m2.bytes, m1.bytes, "program {i}, blocks of {max}");
        }
        compared += 1;
        if s1.r[15].wrapping_sub(CODE) >= 16 {
            long += 1;
        }
    }
    assert!(compared > 1_000, "only {compared} programs halted");
    assert!(
        long > 300,
        "only {long} programs ran past their first four words"
    );
}

#[test]
fn fixed_programs_run_the_same_in_blocks() {
    let progs: [&[u32]; 2] = [
        &[
            0xE3A0_0000,
            0xE280_0001,
            0xE350_000A,
            0x1AFF_FFFC,
            0xEF00_0002,
        ],
        &[
            0xE92D_4010,
            0xE3A0_4003,
            0xEB00_0001,
            0xE080_0004,
            0xE8BD_8010,
            0xE3A0_0027,
            0xE12F_FF1E,
        ],
    ];
    for prog in progs {
        let (mut s, mut m) = machine();
        m.put_words(CODE, prog);
        m.put_words(CODE + 0x100, &[0xEF00_0005]);
        s.r[14] = CODE + 0x100;
        let code = m.clone();
        let (mut s1, mut m1) = (s.clone(), m.clone());
        let halt = run(&mut s1, &mut m1, &code, 1000);
        assert_eq!(halt, HaltReason::Svc);
        for max in [1, 2, 256] {
            let (mut s2, mut m2) = (s.clone(), m.clone());
            assert_eq!(run_blocks(&mut s2, &mut m2, &code, max), halt);
            assert_eq!((s2, m2.bytes), (s1.clone(), m1.bytes.clone()));
        }
    }
}

// ---- VFP moves, memory and system registers (words from clang, `-mfpu=neon-fp-armv8`) ----

#[test]
fn vfp_core_and_lane_moves() {
    let r = a32(
        &[
            0xEE00_1A10, // vmov s0, r1
            0xEE10_2A10, // vmov r2, s0
            0xEC44_3B11, // vmov d1, r3, r4
            0xEC56_5B11, // vmov r5, r6, d1
            0xEC44_3A12, // vmov s4, s5, r3, r4
            0xEC58_7A12, // vmov r7, r8, s4, s5
            0xEE23_1B10, // vmov.32 d3[1], r1
            0xEE33_9B10, // vmov.32 r9, d3[1]
            0xEEF1_AB30, // vmov.u8 r10, d1[5]
            0xEE31_BB70, // vmov.s16 r11, d1[3]
            0xEE41_1B50, // vmov.8 d1[2], r1
        ],
        |s, _| {
            s.r[1] = 0x1122_3344;
            s.r[3] = 0xAAAA_0001;
            s.r[4] = 0xBBCC_8002;
        },
    );
    svc(&r, 0);
    let s = &r.s;
    assert_eq!((s.s(0), s.r[2]), (0x1122_3344, 0x1122_3344));
    assert_eq!((s.r[5], s.r[6]), (0xAAAA_0001, 0xBBCC_8002));
    assert_eq!(
        (s.s(4), s.s(5), s.r[7], s.r[8]),
        (0xAAAA_0001, 0xBBCC_8002, 0xAAAA_0001, 0xBBCC_8002)
    );
    assert_eq!((s.d(3), s.r[9]), (0x1122_3344_0000_0000, 0x1122_3344));
    // d1 = BBCC8002_AAAA0001 when read: byte 5 = 0x80, halfword 3 = 0xBBCC; then byte 2 = 0x44
    assert_eq!((s.r[10], s.r[11]), (0x80, 0xFFFF_BBCC));
    assert_eq!(s.d(1), 0xBBCC_8002_AA44_0001);
}

#[test]
fn vfp_immediates_and_fpscr() {
    let r = a32(
        &[
            0xEEB7_3A08, // vmov.f32 s6, #1.5
            0xEEB8_4B00, // vmov.f64 d4, #-2.0
            0xEEF0_3A43, // vmov.f32 s7, s6
            0xEEF1_0A10, // vmrs r0, fpscr
            0xEEE1_1A10, // vmsr fpscr, r1
            0xEEF1_FA10, // vmrs APSR_nzcv, fpscr
        ],
        |s, _| {
            s.fpscr = 0x2300_0010;
            s.r[1] = 0xFFFF_FFFF;
        },
    );
    svc(&r, 0);
    let s = &r.s;
    assert_eq!(
        (s.s(6), s.s(7), s.d(4)),
        (0x3FC0_0000, 0x3FC0_0000, 0xC000_0000_0000_0000)
    );
    assert_eq!(s.r[0], 0x2300_0010);
    // VMSR keeps only FPSCR_MASK (arm32.md §4.6); VMRS APSR_nzcv copies FPSCR[31:28]
    assert_eq!(s.fpscr, arm32_core::state::FPSCR_MASK);
    assert_eq!(s.nzcv, 0xF000_0000);
}

#[test]
fn vfp_loads_and_stores() {
    let r = a32(
        &[
            0xEEB8_4B00, // 0x00 vmov.f64 d4, #-2.0
            0xED90_6A01, // 0x04 vldr s12, [r0, #4] (s8 would be half of d4)
            0xED00_4B02, // 0x08 vstr d4, [r0, #-8]
            0xED9F_5B02, // 0x0C vldr d5, [pc, #8]: 0x0C + 8 + 8 = 0x1C
        ],
        |s, m| {
            s.r[0] = DATA;
            m.put_words(DATA + 4, &[0x4049_0FDB]);
            m.put_words(CODE + 0x1C, &[0x5555_6666, 0x7777_8888]);
        },
    );
    svc(&r, 0);
    assert_eq!(r.s.s(12), 0x4049_0FDB);
    assert_eq!((r.m.word(DATA - 8), r.m.word(DATA - 4)), (0, 0xC000_0000));
    assert_eq!(r.s.d(5), 0x7777_8888_5555_6666);
}

#[test]
fn vfp_multiple_loads_and_stores() {
    let r = a32(
        &[
            0xED2D_8B04, // vpush {d8, d9}
            0xECBD_AB04, // vpop {d10, d11}
            0xECB0_0A03, // vldmia r0!, {s0, s1, s2}
            0xED20_0B04, // vstmdb r0!, {d0, d1}
        ],
        |s, m| {
            s.set_d(8, 0x1111_2222_3333_4444);
            s.set_d(9, 0x5555_6666_7777_8888);
            s.r[0] = DATA;
            m.put_words(DATA, &[0xA, 0xB, 0xC]);
        },
    );
    svc(&r, 0);
    let s = &r.s;
    assert_eq!(r.m.word(STACK - 16), 0x3333_4444);
    assert_eq!(r.m.word(STACK - 4), 0x5555_6666);
    assert_eq!(
        (s.d(10), s.d(11), s.r[13]),
        (0x1111_2222_3333_4444, 0x5555_6666_7777_8888, STACK)
    );
    assert_eq!((s.s(0), s.s(1), s.s(2)), (0xA, 0xB, 0xC));
    // r0 = DATA + 12 - 16; d0 = s1:s0, d1 = s3:s2 with s3 = 0
    assert_eq!(s.r[0], DATA - 4);
    let words: Vec<u32> = (0..4).map(|i| r.m.word(DATA - 4 + 4 * i)).collect();
    assert_eq!(words, [0xA, 0xB, 0xC, 0]);
}

/// `VLDR` needs a word-aligned address (`MemA`): an unaligned one faults before anything is written.
#[test]
fn vfp_unaligned_access_faults() {
    let r = a32(&[0xED90_4A01], |s, _| s.r[0] = DATA + 1); // vldr s8, [r0, #4]
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!((r.s.halt_info, r.s.r[15], r.s.s(8)), (DATA + 5, CODE, 0));
}

#[test]
fn vfp_conditions_and_compare() {
    let setup = |z: bool| {
        move |s: &mut GuestState, _: &mut FlatMemory| {
            s.set_s(1, 0x3FC0_0000); // 1.5
            s.set_s(2, 0x4000_0000); // 2.0
            s.nzcv = if z { Z } else { 0 };
        }
    };
    let vaddeq = 0x0E30_0A81; // vaddeq.f32 s0, s1, s2
    assert_eq!(a32(&[vaddeq], setup(false)).s.s(0), 0);
    assert_eq!(a32(&[vaddeq], setup(true)).s.s(0), 0x4060_0000); // 3.5
    let vselgt = 0xFE30_0A81; // vselgt.f32 s0, s1, s2
    assert_eq!(a32(&[vselgt], setup(false)).s.s(0), 0x3FC0_0000);
    assert_eq!(a32(&[vselgt], setup(true)).s.s(0), 0x4000_0000);
    // vcmp.f32 s1, s2 writes FPSCR, not APSR; vmrs APSR_nzcv, fpscr then copies it
    let vcmp = 0xEEF4_0A41; // vcmp.f32 s1, s2
    let r = a32(&[vcmp], setup(true));
    assert_eq!((r.s.fpscr >> 28, r.s.nzcv), (0b1000, Z));
    let r = a32(&[vcmp, 0xEEF1_FA10], setup(true));
    assert_eq!(r.s.nzcv, N);
}

/// T32: `VPUSH`, a literal `VLDR`, a VFP move in an IT block, `VPOP`.
#[test]
fn vfp_t32_program() {
    let prog: &[u16] = &[
        0xED2D, 0x8B02, // 0x00 vpush {d8}
        0xED9F, 0x0A03, // 0x04 vldr s0, [pc, #12]: Align(0x08, 4) + 12 = 0x14
        0xBF08, // 0x08 it eq
        0xEEF0, 0x0A40, // 0x0A vmoveq.f32 s1, s0
        0xECBD, 0x8B02, // 0x0E vpop {d8}
        0xDF00, // 0x12 svc #0
        0x0000, 0x3F80, // 0x14 .word 0x3F800000
    ];
    let r = t32(&[], |s, m| {
        m.put_halfwords(CODE, prog);
        s.set_d(8, 0xDEAD_BEEF_0BAD_F00D);
        s.nzcv = Z;
    });
    svc(&r, 0);
    assert_eq!((r.s.s(0), r.s.s(1)), (0x3F80_0000, 0x3F80_0000));
    assert_eq!((r.s.d(8), r.s.r[13]), (0xDEAD_BEEF_0BAD_F00D, STACK));
}

// ---- word alignment of the MemA forms (arm32.md §4.5; words from clang) ----

/// `LDRD`/`STRD`, `LDM`/`STM` and multi-register `PUSH`/`POP` need a word-aligned address, 8-byte alignment is not
/// needed, and a fault leaves the registers and memory as they were. A single-register `PUSH` is `STR` (`MemU`) and
/// may be unaligned.
#[test]
fn multi_word_accesses_need_word_alignment() {
    let fault = |words: &[u32], base: u32, at: u32| {
        let r = a32(words, |s, m| {
            s.r[0] = base;
            s.r[13] = base;
            s.r[2] = 0x2222_2222;
            m.put_words(DATA, &[1, 2, 3, 4]);
        });
        assert_eq!(r.halt, HaltReason::Fault, "{words:x?} at {base:#x}");
        assert_eq!((r.s.halt_info, r.s.r[15]), (at, CODE));
        assert_eq!((r.s.r[0], r.s.r[2], r.s.r[13]), (base, 0x2222_2222, base));
        assert_eq!(
            (0..4).map(|i| r.m.word(DATA + 4 * i)).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
    };
    fault(&[0xE1C0_20D0], DATA + 2, DATA + 2); // ldrd r2, r3, [r0]
    fault(&[0xE1C0_20F4], DATA + 1, DATA + 5); // strd r2, r3, [r0, #4]
    fault(&[0xE890_0006], DATA + 2, DATA + 2); // ldm r0, {r1, r2}
    fault(&[0xE990_0006], DATA + 3, DATA + 7); // ldmib r0, {r1, r2}
    fault(&[0xE920_0006], DATA + 9, DATA + 1); // stmdb r0!, {r1, r2}
    fault(&[0xE92D_4010], DATA + 10, DATA + 2); // push {r4, lr}
    fault(&[0xE8BD_4010], DATA + 2, DATA + 2); // pop {r4, lr}

    // word aligned but not 8-byte aligned: fine
    let r = a32(&[0xE1C0_20D0, 0xE990_0006], |s, m| {
        s.r[0] = DATA + 4;
        m.put_words(DATA, &[1, 2, 3, 4]);
    });
    svc(&r, 0);
    assert_eq!((r.s.r[1], r.s.r[2], r.s.r[3]), (3, 4, 3));
    // push {r4} is str r4, [sp, #-4]!: unaligned is allowed
    let r = a32(&[0xE52D_4004], |s, _| {
        s.r[13] = DATA + 7;
        s.r[4] = 0xAABB_CCDD;
    });
    svc(&r, 0);
    assert_eq!(r.s.r[13], DATA + 3);
}

#[test]
fn t32_multi_word_accesses_need_word_alignment() {
    let prog: &[u16] = &[0xE9D0, 0x2301, 0xE890, 0x0006, 0xDF00]; // ldrd r2, r3, [r0, #4]; ldm.w r0, {r1, r2}; svc #0
    let go = |base: u32| {
        t32(&[], |s, m| {
            m.put_halfwords(CODE, prog);
            m.put_words(DATA, &[1, 2, 3, 4]);
            s.r[0] = base;
        })
    };
    let r = go(DATA);
    svc(&r, 0);
    assert_eq!((r.s.r[1], r.s.r[2], r.s.r[3]), (1, 2, 3));
    let r = go(DATA + 2);
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!((r.s.halt_info, r.s.r[15], r.s.r[2]), (DATA + 6, CODE, 0));
}

// ---- Advanced SIMD: immediates, VDUP, VEXT, VTBL, loads and stores (words from clang, `-mfpu=neon`) ----

/// The little-endian value of `bytes`.
fn le(bytes: &[u8]) -> u128 {
    bytes.iter().rev().fold(0, |x, &b| (x << 8) | u128::from(b))
}

/// The D register whose byte `e` is `f(e)`.
fn dbytes(f: impl Fn(u64) -> u64) -> u64 {
    (0..8).fold(0, |x, e| x | ((f(e) & 0xFF) << (8 * e)))
}

/// Memory at `DATA` holding byte `i` at `DATA + i`, for 256 bytes.
fn counting(m: &mut FlatMemory) {
    let words: Vec<u32> = (0..64u32)
        .map(|j| u32::from_le_bytes([0, 1, 2, 3].map(|k| (4 * j + k) as u8)))
        .collect();
    m.put_words(DATA, &words);
}

#[test]
fn neon_immediates_dup_ext_and_tables() {
    let r = a32(
        &[
            0xF281_0252, // vmov.i32 q0, #0x1200
            0xF387_283F, // vmvn.i16 d2, #0xff
            0xF285_3315, // vorr.i32 d3, #0x5500
            0xF387_4B7F, // vbic.i16 q2, #0xff00
            0xF382_6E3A, // vmov.i64 d6, #0xff00ff00ff00ff00
            0xF3BA_8C41, // vdup.16 q4, d1[2]
            0xEECA_1B10, // vdup.8 d10, r1
            0xF2B2_B303, // vext.8 d11, d2, d3, #3
            0xF2B4_C946, // vext.8 q6, q2, q3, #9
            0xF3B0_E9A2, // vtbl.8 d14, {d16, d17}, d18
            0xF3B0_F8E2, // vtbx.8 d15, {d16}, d18
        ],
        |s, _| {
            s.r[1] = 0xABCD;
            s.set_d(3, 0x0000_00AA_0000_0011);
            s.set_q(2, 0x1234_1234_1234_1234_1234_1234_1234_1234);
            s.set_d(7, 0x0F0E_0D0C_0B0A_0908);
            s.set_d(16, 0x1716_1514_1312_1110);
            s.set_d(17, 0x1F1E_1D1C_1B1A_1918);
            s.set_d(18, le(&[0, 15, 16, 255, 8, 3, 17, 7]) as u64);
            s.set_d(15, 0xEEEE_EEEE_EEEE_EEEE);
        },
    );
    svc(&r, 0);
    let s = &r.s;
    assert_eq!(s.q(0), 0x0000_1200_0000_1200_0000_1200_0000_1200);
    assert_eq!(
        (s.d(2), s.d(3)),
        (0xFF00_FF00_FF00_FF00, 0x0000_55AA_0000_5511)
    );
    assert_eq!(s.q(2), 0x0034_0034_0034_0034_0034_0034_0034_0034);
    assert_eq!(s.d(6), 0xFF00_FF00_FF00_FF00);
    // d1 = 0x00001200_00001200: lane 2 of 16 bits is 0x1200
    assert_eq!(s.q(4), 0x1200_1200_1200_1200_1200_1200_1200_1200);
    assert_eq!(s.d(10), 0xCDCD_CDCD_CDCD_CDCD);
    // bytes 3..7 of d2, then bytes 0..2 of d3
    assert_eq!(s.d(11), le(&[0xFF, 0, 0xFF, 0, 0xFF, 0x11, 0x55, 0]) as u64);
    // bytes 9..15 of q2 (34 00 ...), then bytes 0..8 of q3 = d6, then d7's byte 0
    let q6 = le(&[
        0, 0x34, 0, 0x34, 0, 0x34, 0, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 8,
    ]);
    assert_eq!(s.q(6), q6);
    // index 16, 17 and 255 are past a two-register table: 0
    assert_eq!(s.d(14), le(&[0x10, 0x1F, 0, 0, 0x18, 0x13, 0, 0x17]) as u64);
    // VTBX keeps d15's byte where the index is past a one-register table
    assert_eq!(
        s.d(15),
        le(&[0x10, 0xEE, 0xEE, 0xEE, 0xEE, 0x13, 0xEE, 0x17]) as u64
    );
}

#[test]
fn neon_structure_loads() {
    let r = a32(
        &[
            0xF420_0A0D, // vld1.8 {d0, d1}, [r0]!
            0xF420_284F, // vld2.16 {d2, d3}, [r0]
            0xF421_440F, // vld3.8 {d4, d5, d6}, [r1]
            0xF4E1_088F, // vld1.32 {d16[1]}, [r1]
            0xF4E1_158F, // vld2.16 {d17[2], d18[2]}, [r1]
            0xF4E1_4F0F, // vld4.8 {d20[], d21[], d22[], d23[]}, [r1]
            0xF4E1_8CAF, // vld1.32 {d24[], d25[]}, [r1]
            0xF421_8182, // vld4.32 {d8, d10, d12, d14}, [r1], r2
        ],
        |s, m| {
            counting(m);
            s.r[0] = DATA;
            s.r[1] = DATA + 0x40;
            s.r[2] = 0x20;
            s.set_d(16, 0xBBBB_BBBB_BBBB_BBBB);
        },
    );
    svc(&r, 0);
    let s = &r.s;
    assert_eq!(
        (s.d(0), s.d(1), s.r[0]),
        (0x0706_0504_0302_0100, 0x0F0E_0D0C_0B0A_0908, DATA + 16)
    );
    // the halfword k at DATA + 16 is (17 + 2k) << 8 | (16 + 2k); d2 takes the even ones, d3 the odd
    let half = |k: u64| ((17 + 2 * k) << 8) | (16 + 2 * k);
    let lanes = |f: &dyn Fn(u64) -> u64| (0..4).fold(0, |x, e| x | (f(e) << (16 * e)));
    assert_eq!(
        (s.d(2), s.d(3)),
        (lanes(&|e| half(2 * e)), lanes(&|e| half(2 * e + 1)))
    );
    assert_eq!(
        (s.d(4), s.d(5), s.d(6)),
        (
            dbytes(|e| 0x40 + 3 * e),
            dbytes(|e| 0x41 + 3 * e),
            dbytes(|e| 0x42 + 3 * e)
        )
    );
    let w0 = 0x4342_4140u64;
    assert_eq!(s.d(16), (w0 << 32) | 0xBBBB_BBBB);
    assert_eq!((s.d(17), s.d(18)), (0x4140 << 32, 0x4342 << 32));
    assert_eq!(
        [20, 21, 22, 23].map(|d| s.d(d)),
        [0x40, 0x41, 0x42, 0x43].map(|b| dbytes(|_| b))
    );
    assert_eq!((s.d(24), s.d(25)), ((w0 << 32) | w0, (w0 << 32) | w0));
    // VLD4.32: word j (bytes 0x40 + 4j up) goes to lane j / 4 of d8, d10, d12 or d14 by j % 4
    let word = |j: u64| (0..4).fold(0, |x, k| x | ((0x40 + 4 * j + k) << (8 * k)));
    for k in 0..4 {
        assert_eq!(
            s.d(8 + 2 * k as usize),
            word(k) | (word(4 + k) << 32),
            "d{}",
            8 + 2 * k
        );
    }
    assert_eq!(s.r[1], DATA + 0x60);
}

#[test]
fn neon_two_register_members_and_stores() {
    // VLD2.8 with two registers per member: d0, d1 then d2, d3 (ARM `VLD2` multiple, regs = 2)
    let r = a32(&[0xF420_030F], |s, m| {
        counting(m);
        s.r[0] = DATA;
    });
    svc(&r, 0);
    let s = &r.s;
    assert_eq!(
        [0, 1, 2, 3].map(|d| s.d(d)),
        [
            dbytes(|e| 2 * e),
            dbytes(|e| 16 + 2 * e),
            dbytes(|e| 2 * e + 1),
            dbytes(|e| 17 + 2 * e)
        ]
    );
    let r = a32(
        &[
            0xF403_06DF, // vst1.64 {d0, d1, d2}, [r3:64]
            0xF404_444F, // vst3.16 {d4, d5, d6}, [r4]
            0xF485_036D, // vst4.8 {d0[3], d1[3], d2[3], d3[3]}, [r5]!
        ],
        |s, _| {
            s.r[3] = DATA;
            s.r[4] = DATA + 0x40;
            s.r[5] = DATA + 0x80;
            for d in 0..4 {
                s.set_d(d, dbytes(|e| 16 * d as u64 + e));
            }
            for (d, base) in [(4, 0), (5, 0x10), (6, 0x20)] {
                s.set_d(d, (0..4).fold(0, |x, e| x | ((base + e) << (16 * e))));
            }
        },
    );
    svc(&r, 0);
    let words = |at: u32, n: u32| (0..n).map(|i| r.m.word(at + 4 * i)).collect::<Vec<_>>();
    assert_eq!(
        words(DATA, 6),
        [
            0x0302_0100,
            0x0706_0504,
            0x1312_1110,
            0x1716_1514,
            0x2322_2120,
            0x2726_2524
        ]
    );
    // halfwords 0, 0x10, 0x20, 1, 0x11, 0x21, ...
    let halves: Vec<u32> = [0, 0x10, 0x20, 1, 0x11, 0x21, 2, 0x12, 0x22, 3, 0x13, 0x23]
        .chunks(2)
        .map(|p| p[0] | (p[1] << 16))
        .collect();
    assert_eq!(words(DATA + 0x40, 6), halves);
    assert_eq!(
        (r.m.word(DATA + 0x80), r.s.r[5]),
        (0x3323_1303, DATA + 0x84)
    );
}

/// An alignment the encoding names faults before anything is loaded; without one, any address works.
#[test]
fn neon_alignment() {
    let vld1 = 0xF420_0AEF; // vld1.64 {d0, d1}, [r0:128]
    let r = a32(&[vld1], |s, m| {
        counting(m);
        s.r[0] = DATA + 8;
        s.set_d(0, 0xAAAA);
    });
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!(
        (r.s.halt_info, r.s.r[15], r.s.d(0)),
        (DATA + 8, CODE, 0xAAAA)
    );
    let r = a32(&[vld1], |s, m| {
        counting(m);
        s.r[0] = DATA + 16;
    });
    svc(&r, 0);
    assert_eq!(r.s.d(0), dbytes(|e| 16 + e));
    let r = a32(&[0xF420_0A0D], |s, m| {
        counting(m);
        s.r[0] = DATA + 3; // vld1.8 {d0, d1}, [r0]!: no alignment named
    });
    svc(&r, 0);
    assert_eq!((r.s.d(0), r.s.r[0]), (dbytes(|e| 3 + e), DATA + 19));
}

/// T32: a structure load, an integer op on Q registers and `VDUP` from a core register.
#[test]
fn neon_t32_program() {
    let hws: [u16; 7] = [
        0xF920, 0x0A0D, // vld1.8 {d0, d1}, [r0]!
        0xEF22, 0x0844, // vadd.i32 q0, q1, q2
        0xEECA, 0x1B10, // vdup.8 d10, r1
        0xDF00, // svc #0
    ];
    let bytes: Vec<u8> = hws.iter().flat_map(|h| h.to_le_bytes()).collect();
    let r = t32(&bytes, |s, m| {
        counting(m);
        s.r[0] = DATA;
        s.r[1] = 0x1_2345;
        s.set_q(1, 0x0000_0004_0000_0003_0000_0002_FFFF_FFFF);
        s.set_q(2, 0x0000_0010_0000_0020_0000_0030_0000_0002);
    });
    svc(&r, 0);
    assert_eq!(r.s.r[0], DATA + 16);
    assert_eq!(r.s.q(0), 0x0000_0014_0000_0023_0000_0032_0000_0001);
    assert_eq!(r.s.d(10), 0x4545_4545_4545_4545);
}

/// `VRECPS` (`2 - n × m`) and `VRSQRTS` (`(3 - n × m) / 2`) take infinity × 0 as a zero product, with a flushed
/// denormal counting as zero, where a fused or host sequence would give a NaN (AArch32 `FPRecipStep`,
/// `FPRSqrtStep`; arm32.md §4.6). Lanes are (n, m) pairs in d2 and d4.
#[test]
fn vrecps_and_vrsqrts_special_cases() {
    let run = |word: u32, n: [u32; 2], m: [u32; 2]| {
        let pair = |l: [u32; 2]| u64::from(l[0]) | (u64::from(l[1]) << 32);
        let r = a32(&[word], |s, _| {
            s.set_d(2, pair(n));
            s.set_d(4, pair(m));
        });
        svc(&r, 0);
        ([r.s.d(0) as u32, (r.s.d(0) >> 32) as u32], r.s.fpscr & 0x9F)
    };
    let (inf, ninf, one, two, half3) = (
        0x7F80_0000,
        0xFF80_0000,
        0x3F80_0000,
        0x4000_0000,
        0x3FC0_0000,
    );
    let vrecps = 0xF202_0F14; // vrecps.f32 d0, d2, d4
    assert_eq!(
        run(vrecps, [inf, 0x0000_0001], [0, inf]),
        ([two, two], 0x80)
    ); // the denormal raises IDC only
    assert_eq!(
        run(vrecps, [two, inf], [half3, 0x8000_0000]),
        ([0xBF80_0000, two], 0)
    );
    let vrsqrts = 0xF222_0F14; // vrsqrts.f32 d0, d2, d4
    assert_eq!(run(vrsqrts, [inf, one], [0, one]), ([half3, one], 0));
    assert_eq!(run(vrsqrts, [two, ninf], [half3, two]), ([0, inf], 0));
}

/// Ordered accesses (`LDA*`/`STL*`) require natural alignment even when plain loads/stores do not.
#[test]
fn ordered_accesses_require_alignment() {
    // lda r0, [r1] (E1910C9F)
    let r = a32(&[0xE191_0C9F], |s, m| {
        s.r[0] = 7;
        s.r[1] = DATA + 1;
        m.put_words(DATA, &[0x1234_5678, 0]);
    });
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!((r.s.r[15], r.s.halt_info, r.s.r[0]), (CODE, DATA + 1, 7));

    // stl r0, [r1] (E181FC90)
    let r = a32(&[0xE181_FC90], |s, m| {
        s.r[0] = 7;
        s.r[1] = DATA + 1;
        m.put_words(DATA, &[0, 0]);
    });
    assert_eq!(r.halt, HaltReason::Fault);
    assert_eq!(
        (r.s.r[15], r.s.halt_info, r.m.word(DATA)),
        (CODE, DATA + 1, 0)
    );

    // ldah r0, [r1] (E1F10C9F) and stlh r0, [r1] (E1E1FC90)
    let r = a32(&[0xE1F1_0C9F], |s, _| {
        s.r[0] = 9;
        s.r[1] = DATA + 1;
    });
    assert_eq!(
        (r.halt, r.s.halt_info, r.s.r[0]),
        (HaltReason::Fault, DATA + 1, 9)
    );
    let r = a32(&[0xE1E1_FC90], |s, _| {
        s.r[0] = 9;
        s.r[1] = DATA + 1;
    });
    assert_eq!(
        (r.halt, r.s.halt_info, r.m.word(DATA)),
        (HaltReason::Fault, DATA + 1, 0)
    );
}

/// Failed predicates must skip `UDF`, non-FPSCR `VMRS`/`VMSR`, and invalid CP15 reads (advancing IT).
#[test]
fn failed_predicates_do_not_trap() {
    // Thumb: it eq; udf #7; svc #0 (svc resumes at CODE + 6)
    let r = t32(&[0x08, 0xBF, 0x07, 0xDE, 0x00, 0xDF], |s, _| s.nzcv = 0);
    assert_eq!(
        (r.halt, r.s.r[15], r.s.it_state),
        (HaltReason::Svc, CODE + 6, 0)
    );
    let r = t32(&[0x08, 0xBF, 0x07, 0xDE, 0x00, 0xDF], |s, _| s.nzcv = Z);
    assert_eq!((r.halt, r.s.r[15]), (HaltReason::Undefined, CODE + 2));

    // A32: vmrseq r0, fpexc (0x0EF80A10); svc #0 resumes at CODE + 8
    let r = a32(&[0x0EF8_0A10], |s, _| {
        s.r[0] = 7;
        s.nzcv = 0;
    });
    assert_eq!(
        (r.halt, r.s.r[15], r.s.r[0]),
        (HaltReason::Svc, CODE + 8, 7)
    );
    let r = a32(&[0x0EF8_0A10], |s, _| {
        s.r[0] = 7;
        s.nzcv = Z;
    });
    assert_eq!((r.halt, r.s.r[15]), (HaltReason::Undefined, CODE));

    // A32: mrceq APSR_nzcv, ... (0x0E1DFF70); svc #0 resumes at CODE + 8
    let r = a32(&[0x0E1D_FF70], |s, _| s.nzcv = 0);
    assert_eq!((r.halt, r.s.r[15]), (HaltReason::Svc, CODE + 8));
    let r = a32(&[0x0E1D_FF70], |s, _| s.nzcv = Z);
    assert_eq!((r.halt, r.s.r[15]), (HaltReason::Undefined, CODE));
}

/// Re-entering `interp::run` with a misaligned A32 PC must fault again without executing there.
#[test]
fn misaligned_a32_pc_faults_on_reentry() {
    let (mut s, mut m) = machine();
    m.put_words(0x2000, &[0xE12F_FF10]); // bx r0
    m.write_bytes(0x1002, &0xE3A0_0007u32.to_le_bytes()); // mov r0, #7
    s.r[15] = 0x2000;
    s.r[0] = 0x1002;
    let code = m.clone();
    assert_eq!(run(&mut s, &mut m, &code, 10), HaltReason::Fault);
    assert_eq!((s.r[15], s.halt_info, s.r[0]), (0x1002, 0x1002, 0x1002));
    // Re-enter with unchanged state and budget 1: must fault again without changing r0.
    assert_eq!(run(&mut s, &mut m, &code, 1), HaltReason::Fault);
    assert_eq!((s.r[15], s.halt_info, s.r[0]), (0x1002, 0x1002, 0x1002));
}

/// A split Thumb-32 fetch fault reports the missing second halfword address while keeping resume PC & IT.
#[test]
fn split_thumb_fetch_reports_missing_halfword() {
    let mut m = FlatMemory::new(0x1000, 0x1000); // ends at 0x2000
    m.put_halfwords(0x1FFE, &[0xF240]); // first halfword of 32-bit MOVW at end of mapping
    let mut s = GuestState::new();
    s.thumb = 1;
    s.r[15] = 0x1FFE;
    s.it_state = 0x08;
    s.nzcv = Z;
    let code = m.clone();
    assert_eq!(run(&mut s, &mut m, &code, 10), HaltReason::Fault);
    assert_eq!((s.halt_info, s.r[15], s.it_state), (0x2000, 0x1FFE, 0x08));
}

/// A stop request is a poll point at every instruction: `run` halts `Poll` before running anything.
#[test]
fn a_stop_request_halts_before_the_next_instruction() {
    let r = a32(&[0xE3A0_0001], |s, _| s.halt_req = 1); // mov r0, #1
    assert_eq!(r.halt, HaltReason::Poll);
    assert_eq!((r.s.r[0], r.s.r[15], r.s.halt_info), (0, CODE, 0));
    let r = a32(&[0xE3A0_0001], |_, _| {});
    assert_eq!((r.halt, r.s.r[0]), (HaltReason::Svc, 1));
}

/// Ordered loads/stores/exclusives invoke the acquire/release `GuestMemory` methods.
#[test]
fn ordered_memory_methods_are_invoked() {
    use arm32_core::interp::{GuestMemory, MemFault};
    struct TracingMem {
        inner: FlatMemory,
        events: Vec<&'static str>,
    }
    impl GuestMemory for TracingMem {
        fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
            self.events.push("r");
            self.inner.read(addr, buf)
        }
        fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
            self.events.push("w");
            self.inner.write(addr, data)
        }
        fn read_acquire(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
            self.events.push("ra");
            self.inner.read(addr, buf)
        }
        fn write_release(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
            self.events.push("wr");
            self.inner.write(addr, data)
        }
        fn compare_exchange(
            &mut self,
            addr: u32,
            size: u32,
            expected: u64,
            new: u64,
            release: bool,
        ) -> Result<bool, MemFault> {
            self.events.push(if release { "cx_rel" } else { "cx" });
            self.inner
                .compare_exchange(addr, size, expected, new, release)
        }
    }
    let (mut s, mut inner) = machine();
    inner.put_words(
        CODE,
        &[
            0xE191_0C9F, // lda r0, [r1]
            0xE181_FC90, // stl r0, [r1]
            0xE191_2E9F, // ldaex r2, [r1]
            0xE181_3E92, // stlex r3, r2, [r1]
            0xE191_2F9F, // ldrex r2, [r1]
            0xE181_3F92, // strex r3, r2, [r1]
            SVC0,
        ],
    );
    s.r[1] = DATA;
    let code = inner.clone();
    let mut mem = TracingMem {
        inner,
        events: Vec::new(),
    };
    assert_eq!(run(&mut s, &mut mem, &code, 100), HaltReason::Svc);
    assert_eq!(mem.events, ["ra", "wr", "ra", "cx_rel", "r", "cx"]);
}

/// `Op::Select` on `V128` preserves all 128 bits.
#[test]
fn select_preserves_v128() {
    use arm32_core::ItState;
    use arm32_core::interp::exec_block;
    use arm32_core::ir::{Builder, Op, Terminator};
    let mut b = Builder::new(CODE, ItState::NONE);
    let c = b.value(Op::ConstBit(true));
    let hi = 1u128 << 100;
    let t = b.value(Op::ConstV { q: true, bits: hi });
    let f = b.value(Op::ConstV { q: true, bits: 0 });
    let sel = b.value(Op::Select(c, t, f));
    b.effect(Op::SetV {
        q: true,
        n: 0,
        value: sel,
    });
    let block = b.finish(Terminator::Jump(CODE + 4)).unwrap();
    let (mut s, mut m) = machine();
    exec_block(&mut s, &mut m, &block);
    assert_eq!(s.q(0), hi);
}

/// `run_raw` with a stop request that another thread stores while it runs: a counting loop (A32 `add r0, r0, #1;
/// b .-4`, T32 `adds r0, #1; b .-2`) halts `Poll` at the loop long before its budget, and `halt_req` is still set.
/// The budget is small enough that a lost stop fails in seconds instead of hanging.
#[test]
fn run_raw_stops_on_a_request_from_another_thread() {
    use arm32_core::interp::run_raw;
    use std::sync::atomic::{AtomicU32, Ordering};
    const BUDGET: u32 = 1 << 24;
    for thumb in [false, true] {
        let (mut s, mut m) = machine();
        if thumb {
            s.thumb = 1;
            m.put_halfwords(CODE, &[0x3001, 0xE7FD]);
        } else {
            m.put_words(CODE, &[0xE280_0001, 0xEAFF_FFFD]);
        }
        let code = m.clone();
        let ctx = std::ptr::from_mut(&mut s);
        let halt = std::thread::scope(|scope| {
            // SAFETY: an aligned `u32` of the live `s`, accessed only atomically until the scope ends.
            let flag = unsafe { AtomicU32::from_ptr(&raw mut (*ctx).halt_req) };
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                flag.store(1, Ordering::Release);
            });
            // SAFETY: only the atomic view above touches `*ctx` during the call.
            unsafe { run_raw(ctx, &mut m, &code, BUDGET) }
        });
        assert_eq!(halt, HaltReason::Poll, "thumb {thumb}");
        assert_eq!((s.halt_req, s.halt_reason), (1, HaltReason::Poll as u32));
        assert!(s.r[15] == CODE || s.r[15] == CODE + if thumb { 2 } else { 4 });
        assert!(
            s.r[0] > 0 && s.r[0] < BUDGET / 4,
            "thumb {thumb}: r0 {}",
            s.r[0]
        );
    }
}

/// `run` and `run_raw` from equal states: the same reason, state and memory. Data processing, a store and a load, a T32
/// IT block, a fault (the state before the faulting `ldr`) and the counter (`cnt_scale` and `cnt_offset` reach the
/// copy that `run_raw` runs on).
#[test]
fn run_raw_matches_run() {
    use arm32_core::interp::run_raw;
    type Setup = fn(&mut GuestState, &mut FlatMemory);
    let cases: [(&str, Setup); 4] = [
        ("load and store", |s, m| {
            // mov r0, #5; str r0, [r1]; ldr r2, [r1]; add r3, r2, r0; svc #0
            m.put_words(
                CODE,
                &[0xE3A0_0005, 0xE581_0000, 0xE591_2000, 0xE082_3000, SVC0],
            );
            s.r[1] = DATA;
        }),
        ("t32 it block", |s, m| {
            // cmp r0, #0; ite eq; moveq r1, #1; movne r1, #2; svc #0
            m.write_bytes(
                CODE,
                &[0x00, 0x28, 0x0C, 0xBF, 0x01, 0x21, 0x02, 0x21, 0x00, 0xDF],
            );
            s.thumb = 1;
        }),
        ("fault", |s, m| {
            // mov r0, #5; ldr r2, [r1] with r1 outside the memory
            m.put_words(CODE, &[0xE3A0_0005, 0xE591_2000, SVC0]);
            s.r[1] = 0x10;
        }),
        ("counter", |s, m| {
            // mrrc p15, 1, r0, r1, c14: (1000 × 2.0) - 100
            m.put_words(CODE, &[0xEC51_0F1E, SVC0]);
            m.ticks = 1000;
            s.cnt_scale = 2 << 32;
            s.cnt_offset = 100;
        }),
    ];
    for (name, setup) in cases {
        let (mut s, mut m) = machine();
        setup(&mut s, &mut m);
        let code = m.clone();
        let (mut s1, mut m1) = (s.clone(), m.clone());
        let (mut s2, mut m2) = (s, m);
        let h1 = run(&mut s1, &mut m1, &code, 100);
        // SAFETY: `s2` is a live local that nothing else touches during the call.
        let h2 = unsafe { run_raw(&mut s2, &mut m2, &code, 100) };
        assert_eq!(h1, h2, "{name}");
        assert_eq!(s1, s2, "{name}");
        assert_eq!(m1.bytes, m2.bytes, "{name}");
    }
    // the counter case read the runtime part through the copy
    let (mut s, mut m) = machine();
    m.put_words(CODE, &[0xEC51_0F1E, SVC0]);
    m.ticks = 1000;
    s.cnt_scale = 2 << 32;
    s.cnt_offset = 100;
    let code = m.clone();
    // SAFETY: as above.
    assert_eq!(
        unsafe { run_raw(&mut s, &mut m, &code, 100) },
        HaltReason::Svc
    );
    assert_eq!((s.r[0], s.r[1]), (1900, 0));
}

/// `run_raw` writes back only the architectural part: sentinels in the runtime part stay, on a halt and on a fault.
#[test]
fn run_raw_keeps_the_runtime_part() {
    use arm32_core::interp::run_raw;
    for (name, words) in [
        ("svc", &[0xE3A0_0005, SVC0][..]),
        ("fault", &[0xE3A0_0005, 0xE591_2000][..]),
    ] {
        let (mut s, mut m) = machine();
        m.put_words(CODE, words);
        s.r[1] = 0x10;
        s.guest_base = 0x1111;
        s.hash_table = 0x2222;
        s.ring = 0x3333;
        s.dispatcher = 0x4444;
        s.exit_stub = 0x5555;
        s.hash_shift = 0x66;
        s.ring_index = 0x77;
        s._rt_pad = 0x88;
        s.host_sp = 0x9999;
        s.host_fpcr = 0xAAAA;
        s._rt_rsvd = [0xBB; 40];
        let before = s.clone();
        let code = m.clone();
        // SAFETY: `s` is a live local that nothing else touches during the call.
        let halt = unsafe { run_raw(&mut s, &mut m, &code, 100) };
        let want = if name == "svc" {
            HaltReason::Svc
        } else {
            HaltReason::Fault
        };
        assert_eq!(halt, want, "{name}");
        assert_eq!(s.r[0], 5, "{name}");
        let runtime = |g: &GuestState| {
            (
                (
                    g.guest_base,
                    g.hash_table,
                    g.ring,
                    g.dispatcher,
                    g.exit_stub,
                ),
                (g.hash_shift, g.ring_index, g.halt_req, g._rt_pad),
                (
                    g.cnt_scale,
                    g.cnt_offset,
                    g.host_sp,
                    g.host_fpcr,
                    g._rt_rsvd,
                ),
            )
        };
        assert_eq!(runtime(&s), runtime(&before), "{name}");
    }
}
