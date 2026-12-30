// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Safe Rust facade over the static Switch package importer (`engine/peanuts/import`).
//!
//! On platforms where the C importer cannot be compiled (notably Windows MSVC, which lacks
//! POSIX `pthread.h` / `unistd.h` and system `zlib.h`), every operation returns
//! [`ImportError::Unsupported`] cleanly so higher-level crates stay buildable and testable.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("native package importer is not available on this target: {0}")]
    Unsupported(String),
    #[error("import cancelled")]
    Cancelled,
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("importer error: {0}")]
    Ffi(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    Base,
    Update,
    Dlc,
    Unknown(i32),
}

impl TitleKind {
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Base,
            1 => Self::Update,
            2 => Self::Dlc,
            other => Self::Unknown(other),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Update => "update",
            Self::Dlc => "dlc",
            Self::Unknown(_) => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleInfo {
    pub title_id: String,
    pub app_id: String,
    pub kind: TitleKind,
    pub version: u32,
    pub name: String,
    pub publisher: String,
    pub size: u64,
    pub unpack: u64,
    pub check: u64,
    pub programs: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakeOptions {
    /// `None` = include all updates, `Some(0)` = no updates, `Some(v)` = only version `v`.
    pub update: Option<i64>,
    /// Add-on title IDs (16 hex digits) to exclude.
    pub without: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub keys: PathBuf,
    pub base_title_id: String,
    pub threads: Option<i32>,
    pub keep_base: bool,
    pub program: Option<i32>,
    pub take: Option<TakeOptions>,
}

impl ImportOptions {
    pub fn new(keys: impl Into<PathBuf>, base_title_id: impl Into<String>) -> Self {
        Self {
            keys: keys.into(),
            base_title_id: base_title_id.into(),
            threads: None,
            keep_base: false,
            program: None,
            take: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResult {
    pub out_nup: PathBuf,
    pub title_id: String,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupEntry {
    pub path: String,
    pub size: u64,
    pub offset: u64,
    pub codec: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub nup_path: PathBuf,
    pub entries: Vec<NupEntry>,
    pub total_bytes: u64,
}

pub type StepProgressCb<'a> = &'a mut dyn FnMut(&str, u64, u64);

/// Returns `true` if the static C importer backend was compiled for this target.
pub const fn is_native_available() -> bool {
    cfg!(import_sys_native)
}

#[cfg(import_sys_native)]
mod ffi {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_longlong, c_ulonglong, c_void};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use super::{
        ImportError, ImportOptions, ImportResult, NupEntry, TitleInfo, TitleKind, VerifyReport,
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct RawInfo {
        title_id: [c_char; 17],
        app_id: [c_char; 17],
        kind: c_int,
        version: u32,
        name: [c_char; 256],
        publisher: [c_char; 256],
        size: c_ulonglong,
        unpack: c_ulonglong,
        check: c_ulonglong,
        programs: u32,
    }

    impl Default for RawInfo {
        fn default() -> Self {
            Self {
                title_id: [0; 17],
                app_id: [0; 17],
                kind: 0,
                version: 0,
                name: [0; 256],
                publisher: [0; 256],
                size: 0,
                unpack: 0,
                check: 0,
                programs: 0,
            }
        }
    }

    #[repr(C)]
    struct RawTake {
        update: c_longlong,
        without: *const *const c_char,
        n_without: c_int,
    }

    type ProgressFn =
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, c_longlong, c_longlong)>;
    type VerifyEntryFn = Option<
        unsafe extern "C" fn(*mut c_void, *const c_char, c_ulonglong, c_ulonglong, c_int) -> c_int,
    >;

    unsafe extern "C" {
        fn nximport_keys(prod_keys_path: *const c_char) -> c_int;
        fn nximport_probe(
            nsp_or_xci: *const c_char,
            out: *mut RawInfo,
            max: c_int,
            count: *mut c_int,
        ) -> c_int;
        fn nximport_icon(
            file: *const c_char,
            title_id: *const c_char,
            out_png: *const c_char,
        ) -> c_int;
        fn nximport_write_nup_take(
            out_nup: *const c_char,
            inputs: *const *const c_char,
            n_inputs: c_int,
            base_title_id: *const c_char,
            take: *const RawTake,
            progress: ProgressFn,
            user: *mut c_void,
        ) -> c_int;
        fn nximport_set_threads(n: c_int);
        fn nximport_set_keep_base(on: c_int);
        fn nximport_set_program(n: c_int);
        fn nximport_cancel(on: c_int);
        fn nximport_firmware_fonts(firmware_dir: *const c_char, out_dir: *const c_char) -> c_int;
        fn nximport_verify_nup(
            nup: *const c_char,
            entry: VerifyEntryFn,
            user: *mut c_void,
        ) -> c_int;
        fn nximport_extract_exefs(
            out_dir: *const c_char,
            inputs: *const *const c_char,
            n_inputs: c_int,
            base_title_id: *const c_char,
            progress: ProgressFn,
            user: *mut c_void,
        ) -> c_int;
        fn nximport_last_error() -> *const c_char;
    }

    static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

    fn path_to_cstring(p: &Path, label: &str) -> Result<CString, ImportError> {
        let s = p.to_str().ok_or_else(|| {
            ImportError::InvalidArg(format!("{label} is not valid UTF-8: {}", p.display()))
        })?;
        CString::new(s).map_err(|_| ImportError::InvalidArg(format!("{label} contains NUL byte")))
    }

    fn str_to_cstring(s: &str, label: &str) -> Result<CString, ImportError> {
        CString::new(s).map_err(|_| ImportError::InvalidArg(format!("{label} contains NUL byte")))
    }

    fn c_buf_to_string(buf: &[c_char]) -> String {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let bytes: Vec<u8> = buf[..len].iter().map(|&b| b as u8).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn last_error() -> String {
        unsafe {
            let p = nximport_last_error();
            if p.is_null() {
                "unknown importer error".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    fn load_keys(keys: &Path) -> Result<(), ImportError> {
        let ck = path_to_cstring(keys, "keys path")?;
        let rc = unsafe { nximport_keys(ck.as_ptr()) };
        if rc != 0 {
            return Err(ImportError::Ffi(last_error()));
        }
        Ok(())
    }

    struct ProgressState<'a> {
        cb: &'a mut dyn FnMut(&str, u64, u64),
    }

    unsafe extern "C" fn progress_trampoline(
        user: *mut c_void,
        step: *const c_char,
        done: c_longlong,
        total: c_longlong,
    ) {
        if user.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let state = unsafe { &mut *(user as *mut ProgressState<'_>) };
            let step_s = if step.is_null() {
                ""
            } else {
                unsafe { CStr::from_ptr(step) }.to_str().unwrap_or("")
            };
            let d = done.max(0) as u64;
            let t = total.max(0) as u64;
            (state.cb)(step_s, d, t);
        }));
    }

    struct VerifyState {
        entries: Vec<NupEntry>,
        total_bytes: u64,
    }

    unsafe extern "C" fn verify_trampoline(
        user: *mut c_void,
        path: *const c_char,
        size: c_ulonglong,
        offset: c_ulonglong,
        codec: c_int,
    ) -> c_int {
        if user.is_null() || path.is_null() {
            return 0;
        }
        let ok = catch_unwind(AssertUnwindSafe(|| {
            let state = unsafe { &mut *(user as *mut VerifyState) };
            let p = unsafe { CStr::from_ptr(path) }
                .to_string_lossy()
                .into_owned();
            state.total_bytes = state.total_bytes.saturating_add(size);
            state.entries.push(NupEntry {
                path: p,
                size,
                offset,
                codec,
            });
        }));
        if ok.is_ok() { 0 } else { 1 }
    }

    fn run_with_cancel<T>(cancel: Option<&AtomicBool>, f: impl FnOnce() -> T) -> T {
        unsafe { nximport_cancel(0) };
        let done = AtomicBool::new(false);
        let result = thread::scope(|scope| {
            let watcher = cancel.map(|flag| {
                let done_ref = &done;
                scope.spawn(move || {
                    while !done_ref.load(Ordering::Acquire) {
                        if flag.load(Ordering::Acquire) {
                            unsafe { nximport_cancel(1) };
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                })
            });
            let out = f();
            done.store(true, Ordering::Release);
            if let Some(h) = watcher {
                let _ = h.join();
            }
            out
        });
        unsafe { nximport_cancel(0) };
        result
    }

    pub(crate) fn probe_files(
        inputs: &[&Path],
        keys: &Path,
    ) -> Result<Vec<TitleInfo>, ImportError> {
        let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_keys(keys)?;
        let mut results = Vec::new();
        for inp in inputs {
            let cin = path_to_cstring(inp, "input path")?;
            let mut cap: usize = 64;
            loop {
                let mut buf = vec![RawInfo::default(); cap];
                let mut count: c_int = 0;
                let rc = unsafe {
                    nximport_probe(cin.as_ptr(), buf.as_mut_ptr(), cap as c_int, &mut count)
                };
                if rc != 0 {
                    return Err(ImportError::Ffi(last_error()));
                }
                let n = count.max(0) as usize;
                if n > cap {
                    if cap >= 16_384 {
                        return Err(ImportError::Ffi(format!(
                            "probe returned {n} titles, exceeding maximum buffer ceiling (16384)"
                        )));
                    }
                    cap = n.next_power_of_two().min(16_384);
                    continue;
                }
                for raw in buf.iter().take(n.min(cap)) {
                    results.push(TitleInfo {
                        title_id: c_buf_to_string(&raw.title_id),
                        app_id: c_buf_to_string(&raw.app_id),
                        kind: TitleKind::from_raw(raw.kind),
                        version: raw.version,
                        name: c_buf_to_string(&raw.name),
                        publisher: c_buf_to_string(&raw.publisher),
                        size: raw.size,
                        unpack: raw.unpack,
                        check: raw.check,
                        programs: raw.programs,
                    });
                }
                break;
            }
        }
        Ok(results)
    }

    pub(crate) fn import_to_nup_with_steps(
        out_nup: &Path,
        inputs: &[&Path],
        opts: &ImportOptions,
        cancel: Option<&AtomicBool>,
        progress: Option<&mut dyn FnMut(&str, u64, u64)>,
    ) -> Result<ImportResult, ImportError> {
        if inputs.is_empty() {
            return Err(ImportError::InvalidArg("no input files supplied".into()));
        }
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(ImportError::Cancelled);
        }
        let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_keys(&opts.keys)?;
        unsafe {
            nximport_set_threads(opts.threads.unwrap_or(0));
            nximport_set_keep_base(i32::from(opts.keep_base));
            nximport_set_program(opts.program.unwrap_or(0));
        }

        let cout = path_to_cstring(out_nup, "output .nup path")?;
        let ctid = str_to_cstring(&opts.base_title_id, "base_title_id")?;
        let cinputs: Vec<CString> = inputs
            .iter()
            .map(|p| path_to_cstring(p, "input path"))
            .collect::<Result<_, _>>()?;
        let cptrs: Vec<*const c_char> = cinputs.iter().map(|s| s.as_ptr()).collect();

        let n_inputs = c_int::try_from(cptrs.len())
            .map_err(|_| ImportError::InvalidArg("too many input files".into()))?;
        let without_c: Vec<CString> = opts
            .take
            .as_ref()
            .map(|t| {
                t.without
                    .iter()
                    .map(|id| str_to_cstring(id, "excluded add-on title_id"))
                    .collect::<Result<_, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let without_ptrs: Vec<*const c_char> = without_c.iter().map(|s| s.as_ptr()).collect();
        let n_without = c_int::try_from(without_ptrs.len())
            .map_err(|_| ImportError::InvalidArg("too many excluded add-on title IDs".into()))?;
        let raw_take = opts.take.as_ref().map(|t| RawTake {
            update: t.update.unwrap_or(-1),
            without: if without_ptrs.is_empty() {
                std::ptr::null()
            } else {
                without_ptrs.as_ptr()
            },
            n_without,
        });

        let rc = run_with_cancel(cancel, || match progress {
            Some(cb) => {
                let mut state = ProgressState { cb };
                unsafe {
                    nximport_write_nup_take(
                        cout.as_ptr(),
                        cptrs.as_ptr(),
                        n_inputs,
                        ctid.as_ptr(),
                        raw_take
                            .as_ref()
                            .map_or(std::ptr::null(), |t| t as *const RawTake),
                        Some(progress_trampoline),
                        (&mut state as *mut ProgressState<'_>).cast(),
                    )
                }
            }
            None => unsafe {
                nximport_write_nup_take(
                    cout.as_ptr(),
                    cptrs.as_ptr(),
                    n_inputs,
                    ctid.as_ptr(),
                    raw_take
                        .as_ref()
                        .map_or(std::ptr::null(), |t| t as *const RawTake),
                    None,
                    std::ptr::null_mut(),
                )
            },
        });

        if rc != 0 {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(ImportError::Cancelled);
            }
            let msg = last_error();
            if msg.contains("import was stopped") {
                return Err(ImportError::Cancelled);
            }
            return Err(ImportError::Ffi(msg));
        }

        let bytes_written = std::fs::metadata(out_nup).map(|m| m.len()).unwrap_or(0);
        Ok(ImportResult {
            out_nup: out_nup.to_path_buf(),
            title_id: opts.base_title_id.clone(),
            bytes_written,
        })
    }

    pub(crate) fn verify_nup(nup: &Path, list_entries: bool) -> Result<VerifyReport, ImportError> {
        let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cnup = path_to_cstring(nup, ".nup path")?;
        let mut state = VerifyState {
            entries: Vec::new(),
            total_bytes: 0,
        };
        let rc = if list_entries {
            unsafe {
                nximport_verify_nup(
                    cnup.as_ptr(),
                    Some(verify_trampoline),
                    (&mut state as *mut VerifyState).cast(),
                )
            }
        } else {
            unsafe { nximport_verify_nup(cnup.as_ptr(), None, std::ptr::null_mut()) }
        };
        if rc != 0 {
            return Err(ImportError::Ffi(last_error()));
        }
        Ok(VerifyReport {
            nup_path: nup.to_path_buf(),
            entries: state.entries,
            total_bytes: state.total_bytes,
        })
    }

    pub(crate) fn extract_icon(
        input: &Path,
        title_id: Option<&str>,
        out_png: &Path,
        keys: &Path,
    ) -> Result<(), ImportError> {
        let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_keys(keys)?;
        let cin = path_to_cstring(input, "input path")?;
        let cout = path_to_cstring(out_png, "output PNG path")?;
        let ctid = title_id
            .map(|t| str_to_cstring(t, "title_id"))
            .transpose()?;
        let rc = unsafe {
            nximport_icon(
                cin.as_ptr(),
                ctid.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                cout.as_ptr(),
            )
        };
        if rc != 0 {
            return Err(ImportError::Ffi(last_error()));
        }
        Ok(())
    }

    pub(crate) fn extract_exefs(
        out_dir: &Path,
        inputs: &[&Path],
        base_title_id: &str,
        keys: &Path,
        cancel: Option<&AtomicBool>,
        progress: Option<&mut dyn FnMut(&str, u64, u64)>,
    ) -> Result<(), ImportError> {
        if inputs.is_empty() {
            return Err(ImportError::InvalidArg("no input files supplied".into()));
        }
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(ImportError::Cancelled);
        }
        let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_keys(keys)?;
        unsafe {
            nximport_set_threads(0);
            nximport_set_keep_base(0);
            nximport_set_program(0);
        }
        let cout = path_to_cstring(out_dir, "out_dir")?;
        let ctid = str_to_cstring(base_title_id, "base_title_id")?;
        let cinputs: Vec<CString> = inputs
            .iter()
            .map(|p| path_to_cstring(p, "input path"))
            .collect::<Result<_, _>>()?;
        let cptrs: Vec<*const c_char> = cinputs.iter().map(|s| s.as_ptr()).collect();
        let n_inputs = c_int::try_from(cptrs.len())
            .map_err(|_| ImportError::InvalidArg("too many input files".into()))?;
        let rc = run_with_cancel(cancel, || match progress {
            Some(cb) => {
                let mut state = ProgressState { cb };
                unsafe {
                    nximport_extract_exefs(
                        cout.as_ptr(),
                        cptrs.as_ptr(),
                        n_inputs,
                        ctid.as_ptr(),
                        Some(progress_trampoline),
                        (&mut state as *mut ProgressState<'_>).cast(),
                    )
                }
            }
            None => unsafe {
                nximport_extract_exefs(
                    cout.as_ptr(),
                    cptrs.as_ptr(),
                    n_inputs,
                    ctid.as_ptr(),
                    None,
                    std::ptr::null_mut(),
                )
            },
        });
        if rc != 0 {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(ImportError::Cancelled);
            }
            return Err(ImportError::Ffi(last_error()));
        }
        Ok(())
    }

    pub(crate) fn extract_firmware_fonts(
        firmware_dir: &Path,
        out_dir: &Path,
    ) -> Result<(), ImportError> {
        let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cfw = path_to_cstring(firmware_dir, "firmware_dir")?;
        let cout = path_to_cstring(out_dir, "out_dir")?;
        let rc = unsafe { nximport_firmware_fonts(cfw.as_ptr(), cout.as_ptr()) };
        if rc != 0 {
            return Err(ImportError::Ffi(last_error()));
        }
        Ok(())
    }
}

#[cfg(not(import_sys_native))]
fn unsupported() -> ImportError {
    ImportError::Unsupported(
        "engine/peanuts/import requires a POSIX toolchain + zlib (Linux, Android, macOS, or MinGW-w64); MSVC is not supported"
            .to_string(),
    )
}

/// Probes Switch package files (`.nsp`, `.xci`, `.nsz`, `.xcz`) and returns all discovered titles.
pub fn probe_files(inputs: &[&Path], keys: &Path) -> Result<Vec<TitleInfo>, ImportError> {
    #[cfg(import_sys_native)]
    {
        ffi::probe_files(inputs, keys)
    }
    #[cfg(not(import_sys_native))]
    {
        let _ = (inputs, keys);
        Err(unsupported())
    }
}

/// Imports base, updates, and add-ons for `opts.base_title_id` into a `.nup` container,
/// reporting `(done_bytes, total_bytes)` progress.
pub fn import_to_nup(
    out_nup: &Path,
    inputs: &[&Path],
    opts: &ImportOptions,
    cancel: Option<&AtomicBool>,
    mut progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<ImportResult, ImportError> {
    match progress.as_mut() {
        Some(cb) => {
            let mut adapter = |_step: &str, done: u64, total: u64| (**cb)(done, total);
            import_to_nup_with_steps(out_nup, inputs, opts, cancel, Some(&mut adapter))
        }
        None => import_to_nup_with_steps(out_nup, inputs, opts, cancel, None),
    }
}

/// Same as [`import_to_nup`], also forwarding the importer's step label.
pub fn import_to_nup_with_steps(
    out_nup: &Path,
    inputs: &[&Path],
    opts: &ImportOptions,
    cancel: Option<&AtomicBool>,
    progress: Option<StepProgressCb<'_>>,
) -> Result<ImportResult, ImportError> {
    #[cfg(import_sys_native)]
    {
        ffi::import_to_nup_with_steps(out_nup, inputs, opts, cancel, progress)
    }
    #[cfg(not(import_sys_native))]
    {
        let _ = (out_nup, inputs, opts, cancel, progress);
        Err(unsupported())
    }
}

/// Verifies a `.nup` container (superblock, TOC SHA-256, bounds) and optionally lists all entries.
pub fn verify_nup(nup: &Path, list_entries: bool) -> Result<VerifyReport, ImportError> {
    #[cfg(import_sys_native)]
    {
        ffi::verify_nup(nup, list_entries)
    }
    #[cfg(not(import_sys_native))]
    {
        let _ = (nup, list_entries);
        Err(unsupported())
    }
}

/// Extracts a title's control icon to `out_png`.
pub fn extract_icon(
    input: &Path,
    title_id: Option<&str>,
    out_png: &Path,
    keys: &Path,
) -> Result<(), ImportError> {
    #[cfg(import_sys_native)]
    {
        ffi::extract_icon(input, title_id, out_png, keys)
    }
    #[cfg(not(import_sys_native))]
    {
        let _ = (input, title_id, out_png, keys);
        Err(unsupported())
    }
}

/// Extracts ExeFS-only metadata for NSP-direct mode into `out_dir` without copying RomFS bytes.
pub fn extract_exefs(
    out_dir: &Path,
    inputs: &[&Path],
    base_title_id: &str,
    keys: &Path,
    cancel: Option<&AtomicBool>,
    progress: Option<StepProgressCb<'_>>,
) -> Result<(), ImportError> {
    #[cfg(import_sys_native)]
    {
        ffi::extract_exefs(out_dir, inputs, base_title_id, keys, cancel, progress)
    }
    #[cfg(not(import_sys_native))]
    {
        let _ = (out_dir, inputs, base_title_id, keys, cancel, progress);
        Err(unsupported())
    }
}

/// Extracts shared system fonts from a firmware directory or zip archive into `out_dir`.
pub fn extract_firmware_fonts(firmware_dir: &Path, out_dir: &Path) -> Result<(), ImportError> {
    #[cfg(import_sys_native)]
    {
        ffi::extract_firmware_fonts(firmware_dir, out_dir)
    }
    #[cfg(not(import_sys_native))]
    {
        let _ = (firmware_dir, out_dir);
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_kind_round_trip() {
        assert_eq!(TitleKind::from_raw(0), TitleKind::Base);
        assert_eq!(TitleKind::from_raw(1), TitleKind::Update);
        assert_eq!(TitleKind::from_raw(2), TitleKind::Dlc);
        assert_eq!(TitleKind::from_raw(9), TitleKind::Unknown(9));
        assert_eq!(TitleKind::Base.as_str(), "base");
        assert_eq!(TitleKind::Update.as_str(), "update");
        assert_eq!(TitleKind::Dlc.as_str(), "dlc");
        assert_eq!(TitleKind::Unknown(9).as_str(), "unknown");
    }

    #[test]
    fn import_options_defaults() {
        let opts = ImportOptions::new("prod.keys", "0100000000000000");
        assert_eq!(opts.keys, PathBuf::from("prod.keys"));
        assert_eq!(opts.base_title_id, "0100000000000000");
        assert_eq!(opts.threads, None);
        assert!(!opts.keep_base);
        assert_eq!(opts.program, None);
        assert!(opts.take.is_none());
    }

    #[cfg(not(import_sys_native))]
    #[test]
    fn stub_backend_returns_unsupported() {
        assert!(!is_native_available());
        let err = probe_files(&[], Path::new("prod.keys")).unwrap_err();
        assert!(matches!(err, ImportError::Unsupported(_)));
        let err = verify_nup(Path::new("game.nup"), false).unwrap_err();
        assert!(matches!(err, ImportError::Unsupported(_)));
    }
}
