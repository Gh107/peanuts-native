// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Runs a test program from `elf32_builder` under `qemu-arm -cpu max` (the oracle, arm32.md §7) and reads the state it
// ends in from what its signal handler writes. With `ARM32_ORACLE=cpu` the program runs on the CPU itself instead, on
// an AArch64 machine whose kernel runs AArch32 programs (a phone over adb, say): real hardware as the oracle.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::elf32_builder::{self, Code, SIGINFO_SIZE, StateIn, UCONTEXT_SIZE, layout};

/// The state a test ended in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The signal that stopped it: 4 (SIGILL) at the closing `UDF`, another one if the test itself faulted.
    pub signo: u32,
    /// r0-r15. r15 is the address of the instruction that raised the signal.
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
    /// `uc_mcontext.arm_r0`; r1-r15 and `arm_cpsr` follow, one word each.
    pub const R0: usize = 32;
    pub const CPSR: usize = 96;
    /// `uc_regspace`: the VFP frame (magic, size, `fpregs[32]`, `fpscr`).
    pub const REGSPACE: usize = 232;
    pub const VFP_MAGIC: u32 = 0x5646_5001;
}

/// What [`find_qemu`] returns for `ARM32_ORACLE=cpu`: run the program itself, not under qemu.
pub const CPU_ORACLE: &str = "<cpu>";

/// Whether `oracle` is the CPU itself (`ARM32_ORACLE=cpu`).
pub fn is_cpu(oracle: &Path) -> bool {
    oracle.as_os_str() == CPU_ORACLE
}

/// The oracle: [`CPU_ORACLE`] for `ARM32_ORACLE=cpu`, else the `qemu-arm` to use: `QEMU_ARM`, or `qemu-arm` on `PATH`.
pub fn find_qemu() -> Option<PathBuf> {
    if std::env::var("ARM32_ORACLE").is_ok_and(|v| v == "cpu") {
        return Some(PathBuf::from(CPU_ORACLE));
    }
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

/// Default per-case deadline for `qemu-arm`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Creates a unique executable file under `dir` using `create_new(true)` so pre-existing files (including saved
/// `ARM32_DIFFTEST_KEEP` fixtures from earlier runs sharing a PID) are never overwritten.
pub fn write_unique_elf(dir: &Path, pid: u32, elf: &[u8]) -> Result<PathBuf, String> {
    write_unique_elf_from(dir, pid, SERIAL.fetch_add(1, Ordering::Relaxed), elf)
}

/// Same as [`write_unique_elf`], starting the collision scan at `start_serial`.
pub fn write_unique_elf_from(
    dir: &Path,
    pid: u32,
    start_serial: u32,
    elf: &[u8],
) -> Result<PathBuf, String> {
    let mut serial = start_serial;
    loop {
        let path = dir.join(format!("arm32-difftest-{pid}-{serial}.elf"));
        serial = serial.wrapping_add(1);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create {}: {e}", path.display())),
        };
        if let Err(e) = file.write_all(elf) {
            let _ = std::fs::remove_file(&path);
            return Err(format!("write {}: {e}", path.display()));
        }
        drop(file);
        // qemu-user refuses a program without the execute bit, and exits 1 without a message.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            {
                let _ = std::fs::remove_file(&path);
                return Err(format!("chmod {}: {e}", path.display()));
            }
        }
        return Ok(path);
    }
}

/// Builds the program, runs it under `qemu` with [`DEFAULT_TIMEOUT`], and returns the state it ended in.
pub fn run(qemu: &Path, state: &StateIn, code: Code<'_>, page: &[u8]) -> Result<Snapshot, String> {
    run_with_timeout(qemu, state, code, page, DEFAULT_TIMEOUT)
}

/// Builds the program, runs it under `qemu` bounded by `timeout`, and returns the state it ended in.
pub fn run_with_timeout(
    qemu: &Path,
    state: &StateIn,
    code: Code<'_>,
    page: &[u8],
    timeout: Duration,
) -> Result<Snapshot, String> {
    let elf = elf32_builder::build(state, code, page);
    // ARM32_DIFFTEST_KEEP=<dir> keeps every program there, to run it by hand (`qemu-arm -cpu max -strace <file>`).
    let keep = std::env::var_os("ARM32_DIFFTEST_KEEP").map(PathBuf::from);
    let dir = keep.clone().unwrap_or_else(std::env::temp_dir);
    let path = write_unique_elf(&dir, std::process::id(), &elf)?;
    let cleanup = || {
        if keep.is_none() {
            let _ = std::fs::remove_file(&path);
        }
    };
    let mut child = match spawn(qemu, &path) {
        Ok(c) => c,
        Err(e) => {
            cleanup();
            return Err(format!("run {}: {e}", qemu.display()));
        }
    };
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                cleanup();
                return Err(format!(
                    "qemu-arm timed out after {timeout:?} (input: {})",
                    path.display()
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                cleanup();
                return Err(format!("wait {}: {e}", qemu.display()));
            }
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    cleanup();
    if !status.success() {
        return Err(format!(
            "qemu-arm exited with {status}: {}",
            String::from_utf8_lossy(&stderr)
        ));
    }
    parse(&stdout)
}

/// `ETXTBSY`: the kernel will not run a file that some process still has open for writing.
const ETXTBSY: i32 = 26;

/// Starts the program under `oracle`. Run on the CPU, `exec` can fail with `ETXTBSY` while another test thread's
/// `fork` still holds the new file open for writing (the child closes it only at its own `exec`); that clears within
/// milliseconds, so it is retried. qemu only reads the file and never meets it.
fn spawn(oracle: &Path, path: &Path) -> std::io::Result<std::process::Child> {
    let mut tries = 0;
    loop {
        let mut cmd = if is_cpu(oracle) {
            Command::new(path)
        } else {
            let mut c = Command::new(oracle);
            c.args(["-cpu", "max"]).arg(path);
            c
        };
        match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Err(e) if e.raw_os_error() == Some(ETXTBSY) && tries < 200 => {
                tries += 1;
                thread::sleep(Duration::from_millis(5));
            }
            r => return r,
        }
    }
}
