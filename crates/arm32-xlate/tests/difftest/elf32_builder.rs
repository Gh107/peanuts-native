// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Builds a static ELF32 ARM Linux program that runs one test sequence from a given guest state and reports the state
// it ends in. The sequence ends in `UDF`; the program's own signal handler then writes the signal frame (every core
// register, CPSR, d0-d31 and FPSCR, as the kernel saves them) and the test page to stdout, and exits.

/// Where the parts of the program sit in guest memory.
pub mod layout {
    /// The prologue and the signal handler (A32).
    pub const HARNESS: u32 = 0x0001_0000;
    /// The test sequence, A32 or T32.
    pub const CODE: u32 = 0x0002_0000;
    /// The largest test sequence.
    pub const CODE_MAX: usize = 0x1_0000;
    /// The initial state (`StateIn`), the `sigaction` and `stack_t` records, and the alternate signal stack.
    pub const DATA: u32 = 0x0004_0000;
    pub const STATE_IN: u32 = DATA;
    pub const SIGACTION: u32 = DATA + 0x200;
    pub const STACK_T: u32 = DATA + 0x220;
    pub const ALT_STACK: u32 = DATA + 0x1000;
    pub const ALT_STACK_SIZE: u32 = 0x8000;
    pub const DATA_SIZE: u32 = 0x1000 + ALT_STACK_SIZE;
    /// The page a test may read and write; it is reported at the end.
    pub const PAGE: u32 = 0x0005_0000;
    pub const PAGE_SIZE: usize = 0x1000;
}

/// The guest state a test starts from. Its offsets match `GuestState` where they overlap (r at 0x00, APSR at 0x40,
/// FPSCR at 0x48, d0-d31 at 0x80).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateIn {
    /// r0-r14. The prologue enters the test at `layout::CODE`, so r15 is not given.
    pub r: [u32; 15],
    /// N, Z, C, V, Q and GE in their CPSR bits; other bits are ignored.
    pub apsr: u32,
    pub fpscr: u32,
    pub d: [u64; 32],
    /// Enter the test in T32.
    pub thumb: bool,
}

/// Linux ARM EABI system call numbers.
mod nr {
    pub const WRITE: u32 = 4;
    pub const RT_SIGACTION: u32 = 174;
    pub const SIGALTSTACK: u32 = 186;
    pub const EXIT_GROUP: u32 = 248;
}

/// The signals the handler takes: SIGILL (the `UDF` that ends a test), and SIGTRAP, SIGBUS, SIGFPE and SIGSEGV, so a
/// test that faults reports its state too.
pub const SIGNALS: [u32; 5] = [4, 5, 7, 8, 11];
const SA_SIGINFO: u32 = 0x0000_0004;
const SA_ONSTACK: u32 = 0x0800_0000;

/// Bytes of `siginfo_t` and of the ARM `ucontext` (up to the end of `uc_regspace`) the handler writes.
pub const SIGINFO_SIZE: u32 = 128;
pub const UCONTEXT_SIZE: u32 = 0x2E8;

/// A32 encodings of the few instructions the harness needs (checked against an assembler in `encodings_match`).
pub mod a32 {
    pub const fn movw(rd: u32, imm16: u32) -> u32 {
        0xE300_0000 | ((imm16 >> 12) << 16) | (rd << 12) | (imm16 & 0xFFF)
    }
    pub const fn movt(rd: u32, imm16: u32) -> u32 {
        0xE340_0000 | ((imm16 >> 12) << 16) | (rd << 12) | (imm16 & 0xFFF)
    }
    pub const fn mov_imm8(rd: u32, imm8: u32) -> u32 {
        0xE3A0_0000 | (rd << 12) | (imm8 & 0xFF)
    }
    pub const fn mov_reg(rd: u32, rm: u32) -> u32 {
        0xE1A0_0000 | (rd << 12) | rm
    }
    pub const fn add_imm8(rd: u32, rn: u32, imm8: u32) -> u32 {
        0xE280_0000 | (rn << 16) | (rd << 12) | (imm8 & 0xFF)
    }
    pub const fn ldr_imm(rt: u32, rn: u32, imm12: u32) -> u32 {
        0xE590_0000 | (rn << 16) | (rt << 12) | (imm12 & 0xFFF)
    }
    pub const fn msr_apsr_nzcvqg(rn: u32) -> u32 {
        0xE12C_F000 | rn
    }
    pub const fn vmsr_fpscr(rt: u32) -> u32 {
        0xEEE1_0A10 | (rt << 12)
    }
    /// `VLDMIA rn{!}, {d0-d15}` or `{d16-d31}`.
    pub const fn vldmia_16(rn: u32, high: bool, wback: bool) -> u32 {
        0xEC90_0B20 | (rn << 16) | ((high as u32) << 22) | ((wback as u32) << 21)
    }
    /// `LDM rn, {registers}` (no writeback).
    pub const fn ldm(rn: u32, regs: u32) -> u32 {
        0xE890_0000 | (rn << 16) | (regs & 0xFFFF)
    }
    pub const SVC0: u32 = 0xEF00_0000;
    pub const UDF0: u32 = 0xE7F0_00F0;
}

/// T32 `UDF #0`.
pub const T32_UDF0: u16 = 0xDE00;

fn mov32(code: &mut Vec<u32>, rd: u32, value: u32) {
    code.push(a32::movw(rd, value & 0xFFFF));
    code.push(a32::movt(rd, value >> 16));
}

fn syscall(code: &mut Vec<u32>, number: u32) {
    code.push(a32::mov_imm8(7, number));
    code.push(a32::SVC0);
}

/// Where a `write` takes its buffer from.
enum Buf {
    Reg(u32),
    Addr(u32),
}

/// The harness: the prologue at `layout::HARNESS`, then the handler. Returns the words and the handler's address.
pub fn harness() -> (Vec<u32>, u32) {
    use layout::*;
    let mut c = Vec::new();
    // sigaltstack(&stack_t, NULL)
    mov32(&mut c, 0, STACK_T);
    c.push(a32::mov_imm8(1, 0));
    syscall(&mut c, nr::SIGALTSTACK);
    // rt_sigaction(sig, &sigaction, NULL, 8) for every signal
    for sig in SIGNALS {
        c.push(a32::mov_imm8(0, sig));
        mov32(&mut c, 1, SIGACTION);
        c.push(a32::mov_imm8(2, 0));
        c.push(a32::mov_imm8(3, 8));
        syscall(&mut c, nr::RT_SIGACTION);
    }
    // Flags, FPSCR, d0-d31, then r0-r15 in one LDM (r15 = entry | thumb, an interworking load).
    mov32(&mut c, 0, STATE_IN);
    c.push(a32::ldr_imm(1, 0, 0x40));
    c.push(a32::msr_apsr_nzcvqg(1));
    c.push(a32::ldr_imm(1, 0, 0x48));
    c.push(a32::vmsr_fpscr(1));
    c.push(a32::add_imm8(1, 0, 0x80));
    c.push(a32::vldmia_16(1, false, true));
    c.push(a32::vldmia_16(1, true, false));
    c.push(a32::ldm(0, 0xFFFF));

    // The handler, entered in A32 with r1 = &siginfo and r2 = &ucontext.
    let handler = HARNESS + 4 * c.len() as u32;
    c.push(a32::mov_reg(4, 1));
    c.push(a32::mov_reg(5, 2));
    // write(1, siginfo, SIGINFO_SIZE); write(1, ucontext, UCONTEXT_SIZE); write(1, PAGE, PAGE_SIZE)
    for (buffer, len) in [
        (Buf::Reg(4), SIGINFO_SIZE),
        (Buf::Reg(5), UCONTEXT_SIZE),
        (Buf::Addr(PAGE), PAGE_SIZE as u32),
    ] {
        c.push(a32::mov_imm8(0, 1));
        match buffer {
            Buf::Reg(rm) => c.push(a32::mov_reg(1, rm)),
            Buf::Addr(addr) => mov32(&mut c, 1, addr),
        }
        c.push(a32::movw(2, len));
        syscall(&mut c, nr::WRITE);
    }
    c.push(a32::mov_imm8(0, 0));
    syscall(&mut c, nr::EXIT_GROUP);
    (c, handler)
}

/// The test sequence, which ends in `UDF #0` of its instruction set.
#[derive(Clone, Copy, Debug)]
pub enum Code<'a> {
    A32(&'a [u32]),
    T32(&'a [u16]),
}

/// The sequence as it sits at `layout::CODE`, with its closing `UDF #0`.
pub fn code_bytes(code: Code<'_>) -> Vec<u8> {
    match code {
        Code::A32(words) => words
            .iter()
            .chain([a32::UDF0].iter())
            .flat_map(|w| w.to_le_bytes())
            .collect(),
        Code::T32(halves) => halves
            .iter()
            .chain([T32_UDF0].iter())
            .flat_map(|h| h.to_le_bytes())
            .collect(),
    }
}

fn words_le(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The data segment: `StateIn`, `sigaction`, `stack_t`; the alternate stack is zero-filled in memory (p_memsz).
fn data_segment(state: &StateIn, handler: u32) -> Vec<u8> {
    use layout::*;
    let mut d = vec![0u8; 0x230];
    let mut put =
        |off: u32, v: u32| d[off as usize..off as usize + 4].copy_from_slice(&v.to_le_bytes());
    for (i, &v) in state.r.iter().enumerate() {
        put(4 * i as u32, v);
    }
    put(0x3C, CODE | u32::from(state.thumb));
    put(0x40, state.apsr);
    put(0x48, state.fpscr);
    for (i, &v) in state.d.iter().enumerate() {
        put(0x80 + 8 * i as u32, v as u32);
        put(0x84 + 8 * i as u32, (v >> 32) as u32);
    }
    let sa = SIGACTION - DATA;
    put(sa, handler); // sa_handler
    put(sa + 4, SA_SIGINFO | SA_ONSTACK); // sa_flags
    put(sa + 8, 0); // sa_restorer
    // sa_mask (8 bytes) stays 0
    let st = STACK_T - DATA;
    put(st, ALT_STACK); // ss_sp
    put(st + 4, 0); // ss_flags
    put(st + 8, ALT_STACK_SIZE); // ss_size
    d
}

struct Segment {
    vaddr: u32,
    bytes: Vec<u8>,
    memsz: u32,
    flags: u32,
}

const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

/// The whole ELF file: harness, test code, data and the test page (`page` bytes, zero-filled to a page).
pub fn build(state: &StateIn, code: Code<'_>, page: &[u8]) -> Vec<u8> {
    use layout::*;
    assert!(
        page.len() <= PAGE_SIZE,
        "the test page holds at most {PAGE_SIZE} bytes"
    );
    let (harness_words, handler) = harness();
    let code_bytes = code_bytes(code);
    assert!(
        code_bytes.len() <= CODE_MAX,
        "the test sequence is longer than {CODE_MAX} bytes"
    );
    let mut page_bytes = page.to_vec();
    page_bytes.resize(PAGE_SIZE, 0);
    let segments = [
        Segment {
            vaddr: HARNESS,
            memsz: 0,
            bytes: words_le(&harness_words),
            flags: PF_R | PF_X,
        },
        Segment {
            vaddr: CODE,
            memsz: 0,
            bytes: code_bytes,
            flags: PF_R | PF_X,
        },
        Segment {
            vaddr: DATA,
            memsz: DATA_SIZE,
            bytes: data_segment(state, handler),
            flags: PF_R | PF_W,
        },
        Segment {
            vaddr: PAGE,
            memsz: 0,
            bytes: page_bytes,
            flags: PF_R | PF_W,
        },
    ];
    elf32(&segments, HARNESS)
}

fn elf32(segments: &[Segment], entry: u32) -> Vec<u8> {
    const EHDR: usize = 52;
    const PHDR: usize = 32;
    let mut out = vec![0u8; 0x1000];
    let mut phdrs = Vec::new();
    for s in segments {
        let offset = out.len() as u32; // page-aligned, so offset ≡ vaddr (mod 0x1000)
        out.extend_from_slice(&s.bytes);
        out.resize(out.len().next_multiple_of(0x1000), 0);
        let filesz = s.bytes.len() as u32;
        phdrs.push([
            1,
            offset,
            s.vaddr,
            s.vaddr,
            filesz,
            s.memsz.max(filesz),
            s.flags,
            0x1000,
        ]);
    }
    let h = &mut out[..EHDR];
    h[..4].copy_from_slice(b"\x7FELF");
    h[4] = 1; // ELFCLASS32
    h[5] = 1; // little-endian
    h[6] = 1; // EV_CURRENT
    let put16 =
        |h: &mut [u8], off: usize, v: u16| h[off..off + 2].copy_from_slice(&v.to_le_bytes());
    let put32 =
        |h: &mut [u8], off: usize, v: u32| h[off..off + 4].copy_from_slice(&v.to_le_bytes());
    put16(h, 16, 2); // ET_EXEC
    put16(h, 18, 40); // EM_ARM
    put32(h, 20, 1); // e_version
    put32(h, 24, entry);
    put32(h, 28, EHDR as u32); // e_phoff
    put32(h, 36, 0x0500_0400); // EABI5, hard-float
    put16(h, 40, EHDR as u16);
    put16(h, 42, PHDR as u16);
    put16(h, 44, segments.len() as u16);
    put16(h, 46, 40); // e_shentsize (no sections)
    for (i, p) in phdrs.iter().enumerate() {
        for (j, v) in p.iter().enumerate() {
            let off = EHDR + i * PHDR + 4 * j;
            out[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    out
}

#[test]
fn encodings_match() {
    // Words from LLVM's assembler (armv8-a) for the source in each comment.
    assert_eq!(a32::movw(0, 0x0210), 0xE300_0210); // movw r0, #0x210
    assert_eq!(a32::movt(0, 0x0004), 0xE340_0004); // movt r0, #0x4
    assert_eq!(a32::movw(2, 0x1000), 0xE301_2000); // movw r2, #0x1000
    assert_eq!(a32::mov_imm8(7, 186), 0xE3A0_70BA); // mov r7, #186
    assert_eq!(a32::mov_reg(4, 1), 0xE1A0_4001); // mov r4, r1
    assert_eq!(a32::add_imm8(1, 0, 0x80), 0xE280_1080); // add r1, r0, #128
    assert_eq!(a32::ldr_imm(1, 0, 0x40), 0xE590_1040); // ldr r1, [r0, #0x40]
    assert_eq!(a32::msr_apsr_nzcvqg(1), 0xE12C_F001); // msr APSR_nzcvqg, r1
    assert_eq!(a32::vmsr_fpscr(1), 0xEEE1_1A10); // vmsr fpscr, r1
    assert_eq!(a32::vldmia_16(1, false, true), 0xECB1_0B20); // vldmia r1!, {d0-d15}
    assert_eq!(a32::vldmia_16(1, true, false), 0xECD1_0B20); // vldmia r1, {d16-d31}
    assert_eq!(a32::ldm(0, 0xFFFF), 0xE890_FFFF); // ldm r0, {r0-r15}
    assert_eq!(a32::SVC0, 0xEF00_0000); // svc #0
    assert_eq!(a32::UDF0, 0xE7F0_00F0); // udf #0
    assert_eq!(T32_UDF0, 0xDE00); // udf #0 (T32)
}

#[test]
fn elf_header_and_segments() {
    let elf = build(&StateIn::default(), Code::A32(&[]), &[0xAA; 4]);
    assert_eq!(&elf[..4], b"\x7FELF");
    assert_eq!(u16::from_le_bytes([elf[18], elf[19]]), 40);
    assert_eq!(u16::from_le_bytes([elf[44], elf[45]]), 4);
    let ph = |i: usize, f: usize| {
        let off = 52 + 32 * i + 4 * f;
        u32::from_le_bytes(elf[off..off + 4].try_into().unwrap())
    };
    for i in 0..4 {
        assert_eq!(
            ph(i, 1) % 0x1000,
            ph(i, 2) % 0x1000,
            "segment {i}: offset and address agree mod a page"
        );
        let (off, filesz) = (ph(i, 1) as usize, ph(i, 4) as usize);
        assert!(off + filesz <= elf.len());
    }
    assert_eq!(ph(1, 2), layout::CODE);
    assert_eq!(ph(2, 5), layout::DATA_SIZE);
    let code_off = ph(1, 1) as usize;
    assert_eq!(&elf[code_off..code_off + 4], &a32::UDF0.to_le_bytes());
    let page_off = ph(3, 1) as usize;
    assert_eq!(&elf[page_off..page_off + 5], &[0xAA, 0xAA, 0xAA, 0xAA, 0]);
}

#[test]
fn sigaction_mask_and_stack_t_do_not_overlap() {
    let elf = build(&StateIn::default(), Code::A32(&[0xE320_F000]), &[]);
    let ph_data_off =
        u32::from_le_bytes(elf[52 + 32 * 2 + 4..52 + 32 * 2 + 8].try_into().unwrap()) as usize;
    let word = |rel: usize| {
        let o = ph_data_off + rel;
        u32::from_le_bytes(elf[o..o + 4].try_into().unwrap())
    };
    assert_eq!(&elf[ph_data_off + 0x20C..ph_data_off + 0x214], &[0u8; 8]);
    assert_eq!(word(0x220), layout::ALT_STACK);
    assert_eq!(word(0x224), 0);
    assert_eq!(word(0x228), layout::ALT_STACK_SIZE);
}
