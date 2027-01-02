// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The three-way comparison (arm32.md §7): one test sequence from one state under `qemu-arm -cpu max` (the oracle),
// `arm32_core::interp::run`, and the translated AArch64 code before and after dead-flag elimination. Every run is
// reduced to the architectural state the guest can see (`Arch`) and the four must agree on every field.

use std::fmt::Write as _;
use std::path::Path;

use arm32_core::interp::{self, FlatMemory, GuestMemory, MemFault, compare_exchange_unshared};
use arm32_core::state::FPSCR_MASK;
use arm32_core::{GuestState, HaltReason, ItState, decode::next_it_state, decode_t32};

use super::elf32_builder::{Code, StateIn, code_bytes, layout};
use super::qemu_runner::{self, Snapshot};

/// What a run ends in, as the guest sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arch {
    /// "Undefined" at the closing `UDF` (SIGILL under qemu), "Fault" for SIGBUS or SIGSEGV and an alignment or
    /// memory fault, otherwise the signal or halt reason.
    pub end: String,
    pub r: [u32; 16],
    pub nzcv: u32,
    /// Q (bit 27) and GE (bits 19:16).
    pub qge: u32,
    pub thumb: bool,
    pub it: u8,
    /// Masked by `FPSCR_MASK`: the bits a guest can hold (arm32.md §4.6).
    pub fpscr: u32,
    pub d: [u64; 32],
    pub page: Vec<u8>,
}

fn end_of_signal(signo: u32) -> String {
    match signo {
        4 => "Undefined".into(),
        7 | 11 => "Fault".into(),
        n => format!("signal {n}"),
    }
}

fn end_of_halt(reason: HaltReason) -> String {
    match reason {
        HaltReason::Undefined => "Undefined".into(),
        HaltReason::Fault => "Fault".into(),
        r => format!("{r:?}"),
    }
}

impl Arch {
    pub fn from_qemu(s: &Snapshot) -> Arch {
        let it = (((s.cpsr >> 25) & 3) | (((s.cpsr >> 10) & 0x3F) << 2)) as u8;
        Arch {
            end: end_of_signal(s.signo),
            r: s.r,
            nzcv: s.cpsr & 0xF000_0000,
            qge: s.cpsr & 0x080F_0000,
            thumb: s.cpsr & (1 << 5) != 0,
            it,
            fpscr: s.fpscr & FPSCR_MASK,
            d: s.d,
            page: s.page.clone(),
        }
    }

    pub fn from_guest(st: &GuestState, reason: HaltReason, page: Vec<u8>) -> Arch {
        let mut d = [0u64; 32];
        for (i, v) in d.iter_mut().enumerate() {
            *v = st.d(i);
        }
        Arch {
            end: end_of_halt(reason),
            r: st.r,
            nzcv: st.nzcv,
            qge: st.qge,
            thumb: st.thumb != 0,
            it: st.it_state,
            fpscr: st.fpscr & FPSCR_MASK,
            d,
            page,
        }
    }
}

/// The fields where `a` and `b` differ, one per line.
/// The core registers `a` and `b` disagree on, as a mask with bit `i` for `ri`.
pub fn reg_mismatch(a: &Arch, b: &Arch) -> u16 {
    (0..16)
        .filter(|&i| a.r[i] != b.r[i])
        .fold(0, |m, i| m | (1 << i))
}

pub fn diff(a: &Arch, b: &Arch) -> String {
    let mut out = String::new();
    if a.end != b.end {
        let _ = writeln!(out, "  end: {} vs {}", a.end, b.end);
    }
    for i in 0..16 {
        if a.r[i] != b.r[i] {
            let _ = writeln!(out, "  r{i}: {:#010x} vs {:#010x}", a.r[i], b.r[i]);
        }
    }
    for (name, x, y) in [
        ("nzcv", a.nzcv, b.nzcv),
        ("qge", a.qge, b.qge),
        ("fpscr", a.fpscr, b.fpscr),
        ("it", u32::from(a.it), u32::from(b.it)),
        ("thumb", u32::from(a.thumb), u32::from(b.thumb)),
    ] {
        if x != y {
            let _ = writeln!(out, "  {name}: {x:#010x} vs {y:#010x}");
        }
    }
    for i in 0..32 {
        if a.d[i] != b.d[i] {
            let _ = writeln!(out, "  d{i}: {:#018x} vs {:#018x}", a.d[i], b.d[i]);
        }
    }
    if a.page.len() != b.page.len() {
        let _ = writeln!(out, "  page length {} vs {}", a.page.len(), b.page.len());
    }
    for (i, (x, y)) in a.page.iter().zip(&b.page).enumerate() {
        if x != y {
            let _ = writeln!(out, "  page[{i:#x}]: {x:#04x} vs {y:#04x}");
        }
    }
    out
}

/// The guest state a test starts from, as `elf32_builder`'s prologue sets it.
pub fn guest_state(si: &StateIn) -> GuestState {
    let mut st = GuestState::new();
    st.r[..15].copy_from_slice(&si.r);
    st.r[15] = layout::CODE;
    st.thumb = u8::from(si.thumb);
    st.nzcv = si.apsr & 0xF000_0000;
    st.qge = si.apsr & 0x080F_0000;
    st.fpscr = si.fpscr & FPSCR_MASK;
    for (i, &v) in si.d.iter().enumerate() {
        st.set_d(i, v);
    }
    st
}

/// The two regions a test may touch: the code (read-only, as qemu maps it) and the test page.
pub struct TestMem {
    pub code: Vec<u8>,
    pub page: Vec<u8>,
}

impl TestMem {
    pub fn new(code: &[u8], page: &[u8]) -> TestMem {
        let mut c = code.to_vec();
        c.resize(code.len().max(1).div_ceil(4096) * 4096, 0);
        let mut p = page.to_vec();
        p.resize(layout::PAGE_SIZE, 0);
        TestMem { code: c, page: p }
    }

    fn region(&mut self, addr: u32, len: usize, write: bool) -> Option<&mut [u8]> {
        let (a, end) = (u64::from(addr), u64::from(addr) + len as u64);
        let page = u64::from(layout::PAGE);
        let code = u64::from(layout::CODE);
        if a >= page && end <= page + self.page.len() as u64 {
            let off = (a - page) as usize;
            return Some(&mut self.page[off..off + len]);
        }
        if !write && a >= code && end <= code + self.code.len() as u64 {
            let off = (a - code) as usize;
            return Some(&mut self.code[off..off + len]);
        }
        None
    }
}

impl GuestMemory for TestMem {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
        let r = self
            .region(addr, buf.len(), false)
            .ok_or(MemFault { addr })?;
        buf.copy_from_slice(r);
        Ok(())
    }

    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
        let r = self
            .region(addr, data.len(), true)
            .ok_or(MemFault { addr })?;
        r.copy_from_slice(data);
        Ok(())
    }

    // No other thread sees a `TestMem`, so plain accesses keep every order.
    fn read_acquire(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), MemFault> {
        self.read(addr, buf)
    }

    fn write_release(&mut self, addr: u32, data: &[u8]) -> Result<(), MemFault> {
        self.write(addr, data)
    }

    fn compare_exchange(
        &mut self,
        addr: u32,
        size: u32,
        expected: u64,
        new: u64,
        _release: bool,
    ) -> Result<bool, MemFault> {
        compare_exchange_unshared(self, addr, size, expected, new)
    }
}

/// The interpreter alone, from the first instruction to a halt.
pub fn run_interp(si: &StateIn, code: &[u8], page: &[u8]) -> (Arch, GuestState) {
    let mut src = FlatMemory::new(layout::CODE, code.len().max(4));
    src.write(layout::CODE, code).expect("code fits");
    let mut mem = TestMem::new(code, page);
    let mut st = guest_state(si);
    let reason = interp::run(&mut st, &mut mem, &src, 1_000_000);
    (Arch::from_guest(&st, reason, mem.page.clone()), st)
}

/// One test: a sequence, its start state, the test page, and any entries besides the first instruction.
#[derive(Clone, Debug)]
pub struct Case<'a> {
    pub name: &'a str,
    pub state: StateIn,
    pub code: Code<'a>,
    pub page: &'a [u8],
    /// The only dispatcher miss allowed to resume through the interpreter.
    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "android"),
            target_arch = "aarch64"
        )),
        allow(dead_code)
    )]
    pub expected_miss: Option<u32>,
    /// Keys to seed discovery with besides the initial instruction.
    pub seeds: &'a [u32],
}

/// What the native runs saw besides the state, for tests that check how the code got there.
#[derive(Clone, Debug, Default)]
pub struct NativeStats {
    pub translated: Vec<u32>,
    /// For the unoptimized and the optimized run.
    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "android"),
            target_arch = "aarch64"
        )),
        allow(dead_code)
    )]
    pub handbacks: [u32; 2],
    pub dispatches: [u64; 2],
}

/// Every disagreement of one case.
#[derive(Clone, Debug)]
pub struct Failure {
    pub text: String,
    /// The core registers any two runners disagreed on, as [`reg_mismatch`] gives them, so a test need not read
    /// `text`.
    pub regs: u16,
    /// Diagnostic only. Early SIGILL never suppresses failures.
    pub oracle_undefined_at: Option<u32>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// Runs `case` under every runner available and returns the agreed state, or every disagreement.
///
/// The oracle runs when `qemu` is given; the native runs only on Linux and Android `aarch64`. The interpreter always runs.
pub fn check(case: &Case<'_>, qemu: Option<&Path>) -> Result<(Arch, NativeStats), Failure> {
    let code = code_bytes(case.code);
    let (int, int_state) = run_interp(&case.state, &code, case.page);
    let mut failures = String::new();
    let mut regs = 0;
    let mut agreed = int.clone();
    let mut oracle_undefined_at = None;
    let closing = layout::CODE + code.len() as u32 - if case.state.thumb { 2 } else { 4 };
    if let Some(q) = qemu {
        match qemu_runner::run(q, &case.state, case.code, case.page) {
            Ok(snap) => {
                if snap.signo == 4 && snap.r[15] != closing && int.r[15] != snap.r[15] {
                    oracle_undefined_at = Some(snap.r[15]);
                }
                let oracle = Arch::from_qemu(&snap);
                let d = diff(&oracle, &int);
                regs |= reg_mismatch(&oracle, &int);
                if !d.is_empty() {
                    let _ = write!(failures, "qemu vs interp:\n{d}");
                }
                agreed = oracle;
            }
            Err(e) => {
                let _ = writeln!(failures, "qemu: {e}");
            }
        }
    }
    let stats = native(case, &code, &int, &int_state, &mut failures, &mut regs);
    if failures.is_empty() {
        Ok((agreed, stats))
    } else {
        Err(Failure {
            text: format!(
                "{}: {}\n{failures}reproduce: {}",
                case.name,
                if case.state.thumb { "T32" } else { "A32" },
                reproducer(case)
            ),
            regs,
            oracle_undefined_at,
        })
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    target_arch = "aarch64"
))]
fn native(
    case: &Case<'_>,
    code: &[u8],
    int: &Arch,
    int_state: &GuestState,
    failures: &mut String,
    regs: &mut u16,
) -> NativeStats {
    use super::a64_runner;
    let mut stats = NativeStats::default();
    let mut seeds = vec![layout::CODE | u32::from(case.state.thumb)];
    seeds.extend_from_slice(case.seeds);
    for (i, optimized) in [false, true].into_iter().enumerate() {
        let t = match a64_runner::translate(code, &seeds, optimized) {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(failures, "translate (optimized: {optimized}): {e}");
                continue;
            }
        };
        let entries: Vec<_> = t.entries.iter().copied().collect();
        if i == 1 && entries != stats.translated {
            let _ = writeln!(failures, "optimization changed entry set");
        }
        stats.translated = entries;
        match a64_runner::run(
            &t,
            code,
            &guest_state(&case.state),
            case.page,
            100_000,
            case.expected_miss,
        ) {
            Ok(n) => {
                let reason = HaltReason::from_u32(n.state.halt_reason).expect("halt reason");
                let arch = Arch::from_guest(&n.state, reason, n.page.clone());
                let mut d = diff(int, &arch);
                *regs |= reg_mismatch(int, &arch);
                if n.state.halt_info != int_state.halt_info {
                    let _ = writeln!(
                        d,
                        "  halt_info: {:#x} vs {:#x}",
                        int_state.halt_info, n.state.halt_info
                    );
                }
                if !d.is_empty() {
                    let _ = write!(failures, "interp vs native (optimized: {optimized}):\n{d}");
                }
                if n.handbacks != u32::from(case.expected_miss.is_some()) {
                    let _ = writeln!(
                        failures,
                        "unexpected handback count {} (optimized: {optimized})",
                        n.handbacks
                    );
                }
                stats.handbacks[i] = n.handbacks;
                stats.dispatches[i] = n.dispatches;
            }
            Err(e) => {
                let _ = writeln!(failures, "native (optimized: {optimized}): {e}");
            }
        }
    }
    stats
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "android"),
    target_arch = "aarch64"
)))]
fn native(
    _case: &Case<'_>,
    _code: &[u8],
    _int: &Arch,
    _int_state: &GuestState,
    _failures: &mut String,
    _regs: &mut u16,
) -> NativeStats {
    NativeStats::default()
}

/// The start state and code of a failing case, to paste into a corpus test.
pub fn reproducer(case: &Case<'_>) -> String {
    let s = &case.state;
    let code = match case.code {
        Code::A32(w) => format!(
            "A32[{}]",
            w.iter()
                .map(|x| format!("{x:#010x}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Code::T32(h) => format!(
            "T32[{}]",
            h.iter()
                .map(|x| format!("{x:#06x}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    format!(
        "{code} r={:x?} apsr={:#x} fpscr={:#x} d={:x?} page={:x?} seeds={:x?} expected_miss={:?}",
        s.r, s.apsr, s.fpscr, s.d, case.page, case.seeds, case.expected_miss
    )
}

/// The lengths, in halfwords, of the T32 prefixes that end outside an IT block, so the closing `UDF` always runs.
pub fn t32_prefixes(code: &[u16]) -> Vec<usize> {
    let mut out = Vec::new();
    let (mut i, mut it) = (0usize, ItState::NONE);
    while i < code.len() {
        let hw0 = code[i];
        let wide = matches!(hw0 >> 11, 0b11101..=0b11111);
        let hw1 = if wide {
            code.get(i + 1).copied().unwrap_or(0)
        } else {
            0
        };
        let insn = decode_t32(hw0, hw1, layout::CODE + 2 * i as u32, it);
        it = next_it_state(&insn, it);
        i += if wide { 2 } else { 1 };
        if !it.in_it() {
            out.push(i);
        }
    }
    out
}

/// Runs `case` after every instruction, not only at its end (CO-07: the full state, FPSCR included, at every exit).
/// The sequence must run straight through: no branches.
pub fn check_every_exit(case: &Case<'_>, qemu: Option<&Path>) -> Result<(), String> {
    let lens: Vec<usize> = match case.code {
        Code::A32(w) => (1..=w.len()).collect(),
        Code::T32(h) => t32_prefixes(h),
    };
    let mut failures = Vec::new();
    for len in lens {
        let code = match case.code {
            Code::A32(w) => Code::A32(&w[..len]),
            Code::T32(h) => Code::T32(&h[..len]),
        };
        let name = format!("{} (first {len})", case.name);
        let prefix = Case {
            name: &name,
            code,
            ..case.clone()
        };
        if let Err(e) = check(&prefix, qemu) {
            failures.push(e.text);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

/// CO-01 reads this mask: only core registers count, and a D register of the same number does not.
#[test]
fn reg_mismatch_names_the_core_registers_that_differ() {
    let a = Arch {
        end: "Undefined".into(),
        r: [0; 16],
        nzcv: 0,
        qge: 0,
        thumb: false,
        it: 0,
        fpscr: 0,
        d: [0; 32],
        page: vec![0; 4],
    };
    let mut b = a.clone();
    assert_eq!(reg_mismatch(&a, &b), 0);
    b.r[0] = 2;
    b.r[12] = 1;
    b.d[12] = 3;
    b.nzcv = 1 << 30;
    b.page[0] = 1;
    assert_eq!(reg_mismatch(&a, &b), (1 << 12) | 1);
}
