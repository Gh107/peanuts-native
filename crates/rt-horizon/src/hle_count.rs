// SPDX-License-Identifier: GPL-3.0-only
//! `DM_HLECOUNT=<file>` (a diagnostic): how many times the guest calls each host function, zero counts included, from
//! engine/host/hle_count.c. While the modules load, each host function a guest import resolves to is wrapped in a stub:
//!
//! ```text
//! ldr x16, =count; movz x17, #1; stadd x17, [x16]; ldr x16, =function; br x16
//! ```
//!
//! It touches only x16 and x17, which a call may clobber, so arguments and results pass unchanged. The stubs are written
//! in writable pages, and sealed read-only and executable when loading ends. SVCs are counted by number. The file is
//! written at exit, on the host's own way out, and at the seconds of `DM_HLECOUNT_AT`: the difference of two snapshots
//! shows what the guest calls in between (where the exit never comes, as on Android, or what a game polls while it waits).

use rt_config::env_store::{HleCount, hle_count};
use rt_config::log::log;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const STUBS_MAX: usize = 8192;
/// Five instructions, a nop, and two 8-byte literals at 0x18 and 0x20.
const STUB_WORDS: usize = 12;
const STUB_BYTES: usize = STUB_WORDS * 4;
const CODE_BYTES: usize = STUBS_MAX * STUB_BYTES;
const SVCS: usize = 256;

struct Entry {
    kind: Vec<u8>,
    name: Vec<u8>,
}

struct Table {
    entries: Vec<Entry>,
    /// The stub of a function under a name. The same function under another name has a count of its own.
    stubs: HashMap<(usize, Vec<u8>), usize>,
    /// The stub pages, 0 before the first stub.
    code: usize,
    sealed: bool,
    late_said: bool,
}

static TABLE: Mutex<Option<Table>> = Mutex::new(None);
/// Outside the lock: the stubs and the SVC entry add to them. A stub holds the address of its count.
static COUNTS: [AtomicU64; STUBS_MAX] = [const { AtomicU64::new(0) }; STUBS_MAX];
static SVC_COUNTS: [AtomicU64; SVCS] = [const { AtomicU64::new(0) }; SVCS];
/// Set by the first import resolved with the switch on, so that an SVC costs one load without it.
static SVCS_ON: AtomicBool = AtomicBool::new(false);

fn table() -> MutexGuard<'static, Option<Table>> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fatal(what: std::fmt::Arguments) -> ! {
    log(format_args!("FATAL DM_HLECOUNT {what}"));
    std::process::abort()
}

fn stub(count: u64, function: u64) -> [u32; STUB_WORDS] {
    [
        0x5800_0000 | ((0x18 / 4) << 5) | 16, // ldr x16, [pc+0x18]: the count's address
        0xD280_0031,                          // movz x17, #1
        0xF820_0000 | (17 << 16) | (16 << 5) | 31, // stadd x17, [x16] (ldadd with destination xzr)
        0x5800_0000 | (((0x20 - 0xc) / 4) << 5) | 16, // ldr x16, [pc+0x14]: the function
        0xD61F_0200,                          // br x16
        0xD503_201F,                          // nop
        count as u32,
        (count >> 32) as u32,
        function as u32,
        (function >> 32) as u32,
        0,
        0,
    ]
}

fn map_code() -> usize {
    // SAFETY: a new private mapping, no address asked for.
    let at = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            CODE_BYTES,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if at == libc::MAP_FAILED {
        fatal(format_args!("mmap"));
    }
    at as usize
}

/// The instruction fetch must see what was written through the data cache.
fn flush_instructions(at: usize, len: usize) {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn sys_icache_invalidate(start: *mut c_void, len: usize);
        }
        // SAFETY: the stub pages, mapped for the life of the process.
        unsafe { sys_icache_invalidate(at as *mut c_void, len) };
    }
    #[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
    {
        use std::arch::asm;
        let ctr: usize;
        // SAFETY: cache maintenance by address on pages this process has mapped, in the architecture's order.
        unsafe {
            asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
            let data_line = 4usize << ((ctr >> 16) & 15);
            for line in ((at & !(data_line - 1))..at + len).step_by(data_line) {
                asm!("dc cvau, {}", in(reg) line, options(nostack));
            }
            asm!("dsb ish", options(nostack));
            let code_line = 4usize << (ctr & 15);
            for line in ((at & !(code_line - 1))..at + len).step_by(code_line) {
                asm!("ic ivau, {}", in(reg) line, options(nostack));
            }
            asm!("dsb ish", "isb", options(nostack));
        }
    }
    #[cfg(not(any(target_vendor = "apple", target_arch = "aarch64")))]
    let _ = (at, len);
}

/// The stub that counts `function` as `name`, or `None` when it is not counted.
fn wrap(kind: &CStr, name: &CStr, function: usize) -> Option<usize> {
    let mut held = table();
    let t = held.get_or_insert_with(|| Table {
        entries: Vec::new(),
        stubs: HashMap::new(),
        code: 0,
        sealed: false,
        late_said: false,
    });
    if t.sealed {
        if !std::mem::replace(&mut t.late_said, true) {
            log(format_args!(
                "[RED] DM_HLECOUNT: resolution after the pages were sealed ({}), later entries are not counted",
                name.to_string_lossy()
            ));
        }
        return None;
    }
    let key = (function, name.to_bytes().to_vec());
    if let Some(&i) = t.stubs.get(&key) {
        return Some(t.code + i * STUB_BYTES);
    }
    let i = t.entries.len();
    if i == STUBS_MAX {
        fatal(format_args!("more than {STUBS_MAX} entries"));
    }
    if t.code == 0 {
        t.code = map_code();
        // SAFETY: the handler is a plain function that lives as long as the process.
        unsafe { libc::atexit(write_at_exit) };
    }
    let at = t.code + i * STUB_BYTES;
    // SAFETY: stub i of the pages mapped above, writable until they are sealed, and the lock is held.
    unsafe {
        (at as *mut [u32; STUB_WORDS]).write(stub(COUNTS[i].as_ptr() as u64, function as u64))
    };
    t.entries.push(Entry {
        kind: kind.to_bytes().to_vec(),
        name: key.1.clone(),
    });
    t.stubs.insert(key, i);
    Some(at)
}

/// The file's text: a header, one row per stub in the order they were made, and the SVCs that were called.
fn rows(entries: &[Entry], counts: &[AtomicU64], svcs: &[AtomicU64]) -> Vec<u8> {
    let mut text = b"kind\tname\tcount\n".to_vec();
    for (e, count) in entries.iter().zip(counts) {
        text.extend_from_slice(&e.kind);
        text.push(b'\t');
        text.extend_from_slice(&e.name);
        text.extend_from_slice(format!("\t{}\n", count.load(Relaxed)).as_bytes());
    }
    for (number, count) in svcs.iter().enumerate() {
        let count = count.load(Relaxed);
        if count != 0 {
            let prefix = if number == 0 { "" } else { "0x" }; // as C's %#x
            text.extend_from_slice(format!("SVC\t{prefix}{number:x}\t{count}\n").as_bytes());
        }
    }
    text
}

/// `%d` is the process ID (runs side by side each write their own file), `%%` a percent sign, as the C's printf had it.
fn file_name(pattern: &str, pid: u32) -> String {
    let (mut name, mut rest) = (String::new(), pattern);
    while let Some(at) = rest.find('%') {
        name.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('d') {
            name.push_str(&pid.to_string());
            rest = after;
        } else {
            name.push('%');
            rest = rest.strip_prefix('%').unwrap_or(rest);
        }
    }
    name + rest
}

fn write_file(asked: &HleCount, suffix: &str) {
    let (text, stubs) = match table().as_ref() {
        Some(t) if t.code != 0 => (rows(&t.entries, &COUNTS, &SVC_COUNTS), t.entries.len()),
        _ => return,
    };
    let path = file_name(&asked.file, std::process::id()) + suffix;
    match std::fs::File::create(&path).and_then(|mut f| f.write_all(&text)) {
        Ok(()) => log(format_args!("DM_HLECOUNT: {stubs} entries → {path}")),
        Err(_) => log(format_args!("[RED] DM_HLECOUNT cannot write {path}")),
    }
}

extern "C" fn write_at_exit() {
    if let Some(asked) = hle_count() {
        write_file(asked, "");
    }
}

/// The number a text starts with, as C's `atof` reads it, 0 without one.
fn seconds(text: &str) -> f64 {
    let text = text.trim_start();
    let ends = text.char_indices().map(|(at, c)| at + c.len_utf8()).rev();
    ends.filter_map(|end| text[..end].parse().ok())
        .next()
        .unwrap_or(0.0)
}

/// One after the other, in the order of the list.
fn snapshots(asked: &HleCount, since_start: Duration, sealed: Instant) {
    for text in asked.at.split(',').filter(|t| !t.is_empty()) {
        let at = seconds(text);
        while (since_start + sealed.elapsed()).as_secs_f64() < at {
            std::thread::sleep(Duration::from_millis(20));
        }
        write_file(asked, &format!(".{text}"));
    }
}

fn seal(asked: &'static HleCount, since_start: Duration) {
    let mut held = table();
    let Some(t) = held.as_mut().filter(|t| t.code != 0 && !t.sealed) else {
        return;
    };
    // SAFETY: the pages map_code mapped; nothing writes them once `sealed` is set, and the lock is held.
    if unsafe {
        libc::mprotect(
            t.code as *mut c_void,
            CODE_BYTES,
            libc::PROT_READ | libc::PROT_EXEC,
        )
    } != 0
    {
        fatal(format_args!("mprotect"));
    }
    t.sealed = true;
    flush_instructions(t.code, CODE_BYTES);
    log(format_args!(
        "DM_HLECOUNT: {} counting stubs sealed",
        t.entries.len()
    ));
    drop(held);
    if !asked.at.is_empty() {
        let sealed = Instant::now();
        let thread = std::thread::Builder::new().name("hlecount".into());
        if let Err(e) = thread.spawn(move || snapshots(asked, since_start, sealed)) {
            log(format_args!(
                "[RED] DM_HLECOUNT_AT: no thread for the snapshots: {e}"
            ));
        }
    }
}

/// What a guest import resolves to: `function`, or with `DM_HLECOUNT` the stub that counts it under `name` (`kind`:
/// HLE, STUB or FORCE). `function` itself when it is null, and once the stubs are sealed.
///
/// # Safety
///
/// `kind` and `name` must be valid NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_count_wrap(
    kind: *const c_char,
    name: *const c_char,
    function: *mut c_void,
) -> *mut c_void {
    if hle_count().is_none() {
        return function;
    }
    SVCS_ON.store(true, Relaxed);
    if function.is_null() {
        return function;
    }
    // SAFETY: the caller's strings.
    let (kind, name) = unsafe { (CStr::from_ptr(kind), CStr::from_ptr(name)) };
    wrap(kind, name, function as usize).map_or(function, |at| at as *mut c_void)
}

/// The modules are loaded: the stubs become executable, and `DM_HLECOUNT_AT` counts its seconds from `since_start_ns`
/// after the process started.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_seal(since_start_ns: u64) {
    if let Some(asked) = hle_count() {
        seal(asked, Duration::from_nanos(since_start_ns));
    }
}

/// The guest called SVC `number`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_svc(number: c_int) {
    if SVCS_ON.load(Relaxed)
        && let Some(count) = usize::try_from(number).ok().and_then(|n| SVC_COUNTS.get(n))
    {
        count.fetch_add(1, Relaxed);
    }
}

/// Writes the file now, where the process leaves without its exit handlers.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_flush() {
    write_at_exit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percent_d_is_the_process_id() {
        assert_eq!(file_name("/a/count-%d.tsv", 42), "/a/count-42.tsv");
        assert_eq!(file_name("%d%%d", 7), "7%d");
        assert_eq!(file_name("100%", 7), "100%");
        assert_eq!(file_name("plain", 7), "plain");
    }

    #[test]
    fn seconds_as_atof_reads_them() {
        assert_eq!(seconds("12"), 12.0);
        assert_eq!(seconds(" 1.5s"), 1.5);
        assert_eq!(seconds("2é"), 2.0);
        assert_eq!(seconds("s"), 0.0);
        assert_eq!(seconds(""), 0.0);
    }

    #[test]
    fn the_rows_of_the_file() {
        let entries = [
            Entry {
                kind: b"HLE".to_vec(),
                name: b"a".to_vec(),
            },
            Entry {
                kind: b"STUB".to_vec(),
                name: b"b".to_vec(),
            },
        ];
        let counts = [AtomicU64::new(0), AtomicU64::new(3)];
        let svcs = [AtomicU64::new(1), AtomicU64::new(0), AtomicU64::new(5)];
        assert_eq!(
            rows(&entries, &counts, &svcs),
            b"kind\tname\tcount\nHLE\ta\t0\nSTUB\tb\t3\nSVC\t0\t1\nSVC\t0x2\t5\n"
        );
    }

    #[test]
    fn a_stub_holds_the_count_and_the_function() {
        let words = stub(0x1122_3344_5566_7788, 0x99AA_BBCC_DDEE_FF00);
        assert_eq!(
            words[..6],
            [
                0x580000D0, 0xD2800031, 0xF831021F, 0x580000B0, 0xD61F0200, 0xD503201F
            ]
        );
        assert_eq!(
            words[6..],
            [0x5566_7788, 0x1122_3344, 0xDDEE_FF00, 0x99AA_BBCC, 0, 0]
        );
    }
}
