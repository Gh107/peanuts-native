// SPDX-License-Identifier: GPL-3.0-only
//! Standalone Python 3.14 launcher for the on-device packer's pool workers.
//! PackService runs <home>/bin/nxpack_worker through Android's linker64.
#[cfg(target_os = "android")]
mod worker_cpu;

use std::env;
use std::ffi::{c_char, c_int, c_void, CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[link(name = "python3.14")]
unsafe extern "C" {
    fn PyInitConfig_Create() -> *mut c_void;
    fn PyInitConfig_Free(config: *mut c_void);
    fn PyInitConfig_SetInt(config: *mut c_void, name: *const c_char, value: i64) -> c_int;
    fn PyInitConfig_SetStr(config: *mut c_void, name: *const c_char, value: *const c_char)
        -> c_int;
    fn PyInitConfig_SetStrList(
        config: *mut c_void,
        name: *const c_char,
        len: usize,
        items: *const *const c_char,
    ) -> c_int;
    fn PyInitConfig_GetExitCode(config: *mut c_void, code: *mut c_int) -> c_int;
    fn PyInitConfig_GetError(config: *mut c_void, message: *mut *const c_char) -> c_int;
    fn Py_InitializeFromInitConfig(config: *mut c_void) -> c_int;
    fn Py_RunMain() -> c_int;
}

fn home_of(program: &OsStr) -> Option<PathBuf> {
    if let Some(home) = env::var_os("NXPACK_PYHOME").filter(|v| !v.is_empty()) {
        return Some(home.into());
    }
    let path = Path::new(program).canonicalize().ok()?;
    let home = path.parent()?.parent()?;
    home.parent().map(|_| home.to_owned())
}

fn run(home: &CStr, args: &[CString]) -> i32 {
    let argv: Vec<_> = args.iter().map(|s| s.as_ptr()).collect();
    // SAFETY: `config` is checked for null before use and freed once below; `home`, `argv`,
    // and the literals stay alive until `Py_InitializeFromInitConfig` finishes copying them.
    // `message` is only read as a C string when non-null.
    unsafe {
        let config = PyInitConfig_Create();
        if config.is_null() {
            eprintln!("[RED] nxpack_worker: cannot allocate Python configuration");
            return 1;
        }
        let ok = PyInitConfig_SetInt(config, c"site_import".as_ptr(), 1) == 0
            && PyInitConfig_SetInt(config, c"parse_argv".as_ptr(), 1) == 0
            && PyInitConfig_SetInt(config, c"install_signal_handlers".as_ptr(), 1) == 0
            && PyInitConfig_SetStr(config, c"home".as_ptr(), home.as_ptr()) == 0
            && PyInitConfig_SetStrList(config, c"argv".as_ptr(), argv.len(), argv.as_ptr()) == 0
            && Py_InitializeFromInitConfig(config) == 0;
        let mut code = 1;
        if !ok && PyInitConfig_GetExitCode(config, &mut code) != 1 {
            let mut message = std::ptr::null();
            PyInitConfig_GetError(config, &mut message);
            let reason = if message.is_null() {
                c"?"
            } else {
                CStr::from_ptr(message)
            };
            eprintln!(
                "[RED] nxpack_worker: Python did not start (home {}): {}",
                home.to_string_lossy(),
                reason.to_string_lossy()
            );
            code = 1;
        }
        PyInitConfig_Free(config);
        if ok {
            Py_RunMain()
        } else {
            code
        }
    }
}

fn main() {
    let args: Vec<_> = env::args_os()
        .map(|s| CString::new(s.as_bytes()).unwrap())
        .collect();
    let program = OsStr::from_bytes(args[0].as_bytes());
    let Some(home) = home_of(program) else {
        eprintln!("[RED] nxpack_worker: no Python home ({} is not <home>/bin/nxpack_worker, and NXPACK_PYHOME is not set)", program.to_string_lossy());
        std::process::exit(1);
    };
    #[cfg(target_os = "android")]
    let _ = std::thread::Builder::new().spawn(android::yield_watch);
    let home = CString::new(home.as_os_str().as_bytes()).unwrap();
    std::process::exit(run(&home, &args));
}

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use std::fs::{read_dir, File};
    use std::io::Read;
    use std::time::Duration;

    unsafe extern "C" {
        fn get_nprocs_conf() -> c_int;
        fn sched_setaffinity(pid: c_int, size: usize, mask: *const u64) -> c_int;
        fn setpriority(which: c_int, who: u32, priority: c_int) -> c_int;
        fn sscanf(s: *const c_char, fmt: *const c_char, ...) -> c_int;
    }

    fn game_running() -> bool {
        let Ok(entries) = read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            if !entry.file_name().as_bytes()[0].is_ascii_digit() {
                continue;
            }
            let mut buf = [0; 127];
            let Ok(n) = File::open(entry.path().join("cmdline")).and_then(|mut f| f.read(&mut buf))
            else {
                continue;
            };
            if worker_cpu::is_game(&buf[..n]) {
                return true;
            }
        }
        false
    }

    // Give a running game the fast cores. Affinity and nice are per thread.
    // Restoring nice may fail without privileges, but affinity still comes back.
    pub fn yield_watch() {
        let (mut lo, mut hi) = (0i32, 2i32);
        if let Some(value) = env::var_os("NXPACK_YIELD_CPUS") {
            let value = CString::new(value.as_bytes()).unwrap();
            // SAFETY: `value` and the format literal are valid NUL-terminated C strings, and
            // `lo`/`hi` are valid writable `c_int` outputs matching `%d-%d`.
            if unsafe { sscanf(value.as_ptr(), c"%d-%d".as_ptr(), &mut lo, &mut hi) } != 2 {
                (lo, hi) = (0, 2);
            }
        }
        let mut last = None;
        loop {
            let game = game_running();
            if last != Some(game) {
                // SAFETY: `get_nprocs_conf` takes no arguments and has no memory preconditions.
                let mask = worker_cpu::cpu_mask(unsafe { get_nprocs_conf() }, game, lo..=hi);
                // SAFETY: `mask` lives for the call and `size_of_val(&mask)` matches its buffer.
                let bind =
                    |tid| unsafe { sched_setaffinity(tid, size_of_val(&mask), mask.as_ptr()) };
                bind(0);
                if let Ok(tasks) = read_dir("/proc/self/task") {
                    for task in tasks.flatten() {
                        if let Ok(tid) = task.file_name().to_string_lossy().parse::<i32>() {
                            bind(tid);
                            // SAFETY: `setpriority` takes scalar values only (`PRIO_PROCESS` = 0).
                            unsafe {
                                setpriority(0, tid as u32, if game { 19 } else { 0 });
                            }
                        }
                    }
                }
                last = Some(game);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}
