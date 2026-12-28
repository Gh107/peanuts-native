// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Runs a test program from `elf32_builder` under `qemu-arm -cpu max` (the oracle, spec §7) and reads the state it
// ends in from what its signal handler writes.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use super::elf32_builder::{self, Code, SIGINFO_SIZE, StateIn, UCONTEXT_SIZE, layout};

/// The state a test ended in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The signal that stopped it: 4 (SIGILL) at the closing `UDF`, another one if the test itself faulted.
    pub signo: u32,
    /// r0–r15. r15 is the address of the instruction that raised the signal.
    pub r: [u32; 16],
    pub cpsr: u32,
    pub fpscr: u32,
    pub d: [u64; 32],
    /// The test page after the test.
    pub page: Vec<u8>,
}

impl Snapshot {
    /// N, Z, C, V in bits 31:28.
    pub fn nzcv(&self) -> u32 {
        self.cpsr & 0xF000_0000
    }

    /// Whether the test stopped at its closing `UDF`: SIGILL at the end of the sequence.
    pub fn ended_normally(&self, code_len_bytes: u32) -> bool {
        self.signo == 4 && self.r[15] == layout::CODE + code_len_bytes
    }
}

/// Offsets in the ARM `ucontext` (Linux `arch/arm/include/asm/ucontext.h`, as qemu-user writes it).
mod uc {
    /// `uc_mcontext.arm_r0`; r1–r15 and `arm_cpsr` follow, one word each.
    pub const R0: usize = 32;
    pub const CPSR: usize = 96;
    /// `uc_regspace`: the VFP frame (magic, size, `fpregs[32]`, `fpscr`).
    pub const REGSPACE: usize = 232;
    pub const VFP_MAGIC: u32 = 0x5646_5001;
}

/// The `qemu-arm` to use: `QEMU_ARM`, or `qemu-arm` on `PATH`.
pub fn find_qemu() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("QEMU_ARM") {
        let pb = PathBuf::from(p);
        return pb.is_file().then_some(pb);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("qemu-arm"))
        .find(|c| c.is_file())
}

/// `qemu-arm`, or `None` to skip the test: only when it is missing and `CI` is unset (as `rt-horizon`'s header test
/// skips without cbindgen). In CI a missing `qemu-arm` fails.
pub fn qemu_or_skip(test: &str) -> Option<PathBuf> {
    let q = find_qemu();
    if q.is_none() {
        assert!(
            std::env::var("CI").is_err(),
            "qemu-arm must be installed in CI to run {test}"
        );
        eprintln!("skipping {test}: qemu-arm not found");
    }
    q
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

/// Parses what the handler wrote: `siginfo_t`, `ucontext`, the test page.
pub fn parse(out: &[u8]) -> Result<Snapshot, String> {
    let (si, ucl) = (SIGINFO_SIZE as usize, UCONTEXT_SIZE as usize);
    let want = si + ucl + layout::PAGE_SIZE;
    if out.len() != want {
        return Err(format!(
            "handler wrote {} bytes, expected {want}",
            out.len()
        ));
    }
    let ucb = &out[si..si + ucl];
    let vfp = &ucb[uc::REGSPACE..];
    if word(vfp, 0) != uc::VFP_MAGIC {
        return Err(format!(
            "no VFP frame in uc_regspace (magic {:#010x})",
            word(vfp, 0)
        ));
    }
    let mut r = [0u32; 16];
    for (i, v) in r.iter_mut().enumerate() {
        *v = word(ucb, uc::R0 + 4 * i);
    }
    let mut d = [0u64; 32];
    for (i, v) in d.iter_mut().enumerate() {
        *v = u64::from(word(vfp, 8 + 8 * i)) | (u64::from(word(vfp, 12 + 8 * i)) << 32);
    }
    Ok(Snapshot {
        signo: word(out, 0),
        r,
        cpsr: word(ucb, uc::CPSR),
        fpscr: word(vfp, 8 + 256),
        d,
        page: out[si + ucl..].to_vec(),
    })
}

static SERIAL: AtomicU32 = AtomicU32::new(0);

/// Builds the program, runs it under `qemu` and returns the state it ended in.
pub fn run(
    qemu: &std::path::Path,
    state: &StateIn,
    code: Code<'_>,
    page: &[u8],
) -> Result<Snapshot, String> {
    let elf = elf32_builder::build(state, code, page);
    let name = format!(
        "arm32-difftest-{}-{}.elf",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    );
    // ARM32_DIFFTEST_KEEP=<dir> keeps every program there, to run it by hand (`qemu-arm -cpu max -strace <file>`).
    let keep = std::env::var_os("ARM32_DIFFTEST_KEEP").map(PathBuf::from);
    let path = keep.clone().unwrap_or_else(std::env::temp_dir).join(name);
    std::fs::write(&path, &elf).map_err(|e| format!("write {}: {e}", path.display()))?;
    // qemu-user refuses a program without the execute bit, and exits 1 without a message.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    let output = Command::new(qemu).args(["-cpu", "max"]).arg(&path).output();
    if keep.is_none() {
        let _ = std::fs::remove_file(&path);
    }
    let output = output.map_err(|e| format!("run {}: {e}", qemu.display()))?;
    if !output.status.success() {
        return Err(format!(
            "qemu-arm exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    parse(&output.stdout)
}
