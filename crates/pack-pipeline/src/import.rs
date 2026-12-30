// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Pure-Rust facade over `archives::import` for probing, importing, verifying,
//! and extracting Switch package containers (`.nsp`, `.xci`, `.nsz`, `.xcz`, `.nup`).
//!
//! Because `archives::import` is pure Rust, every operation is available natively
//! on all supported targets (Linux, Android, macOS, and Windows MSVC/MinGW).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use archives::import::{self as raw, Progress, Request, Take};
use archives::nx::titles::TitleKind as RawTitleKind;
use thiserror::Error;

pub type StepProgressCb<'a> = &'a mut dyn FnMut(&str, u64, u64);

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("import cancelled")]
    Cancelled,
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("importer error: {0}")]
    Importer(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    Base,
    Update,
    Dlc,
}

impl TitleKind {
    pub fn from_raw(raw_kind: RawTitleKind) -> Self {
        match raw_kind {
            RawTitleKind::Base => Self::Base,
            RawTitleKind::Update => Self::Update,
            RawTitleKind::AddOn => Self::Dlc,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Update => "update",
            Self::Dlc => "dlc",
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
    pub threads: Option<usize>,
    pub keep_base: bool,
    pub program: u8,
    pub take: Option<TakeOptions>,
}

impl ImportOptions {
    pub fn new(keys: impl Into<PathBuf>, base_title_id: impl Into<String>) -> Self {
        Self {
            keys: keys.into(),
            base_title_id: base_title_id.into(),
            threads: None,
            keep_base: false,
            program: 0,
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

/// Pure-Rust `archives::import` is available natively on every platform.
pub const fn is_native_available() -> bool {
    true
}

// `archives::import` keeps process-global KEYS, THREADS, and STOP state.
// This lock serializes callers going through `pack_pipeline::import` only;
// Android's `android-pack-jni/src/importer.rs` calls `archives::import::*` directly.
static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

fn map_err(err: archives::nx::NxError) -> ImportError {
    if err.0.contains("import was stopped") {
        ImportError::Cancelled
    } else {
        ImportError::Importer(err.0)
    }
}

fn load_keys(keys: &Path) -> Result<(), ImportError> {
    raw::load_keys(keys).map_err(map_err)
}

struct ResetCancelGuard;

impl Drop for ResetCancelGuard {
    fn drop(&mut self) {
        raw::cancel(false);
    }
}

struct StopWatcherGuard<'a>(&'a AtomicBool);

impl Drop for StopWatcherGuard<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn run_with_cancel<T>(cancel: Option<&AtomicBool>, f: impl FnOnce() -> T) -> T {
    raw::cancel(false);
    let _reset = ResetCancelGuard;
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let watcher = cancel.map(|flag| {
            let done_ref = &done;
            scope.spawn(move || {
                while !done_ref.load(Ordering::Acquire) {
                    if flag.load(Ordering::Acquire) {
                        raw::cancel(true);
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            })
        });
        let _stop_watcher = StopWatcherGuard(&done);
        let out = f();
        drop(_stop_watcher);
        if let Some(h) = watcher {
            let _ = h.join();
        }
        out
    })
}

/// Probes Switch package files (`.nsp`, `.xci`, `.nsz`, `.xcz`) and returns all discovered titles.
pub fn probe_files(inputs: &[&Path], keys: &Path) -> Result<Vec<TitleInfo>, ImportError> {
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_keys(keys)?;
    let mut results = Vec::new();
    for inp in inputs {
        let titles = raw::probe(inp, 0).map_err(map_err)?;
        for info in titles {
            results.push(TitleInfo {
                title_id: format!("{:016x}", info.title_id),
                app_id: format!("{:016x}", info.app_id),
                kind: TitleKind::from_raw(info.kind),
                version: info.version,
                name: String::from_utf8_lossy(&info.name).into_owned(),
                publisher: String::from_utf8_lossy(&info.publisher).into_owned(),
                size: info.size,
                unpack: info.unpack,
                check: 0,
                programs: info.programs,
            });
        }
    }
    Ok(results)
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
    if inputs.is_empty() {
        return Err(ImportError::InvalidArg("no input files supplied".into()));
    }
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(ImportError::Cancelled);
    }
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_keys(&opts.keys)?;
    raw::set_threads(opts.threads.unwrap_or(0));

    let take = match opts.take {
        Some(ref t) => Take::new(t.update.unwrap_or(-1), t.without.iter().map(String::as_str)),
        None => Take::default(),
    };
    let input_bufs: Vec<PathBuf> = inputs.iter().map(|p| p.to_path_buf()).collect();
    let req = Request {
        out: out_nup,
        inputs: &input_bufs,
        base_title_id: &opts.base_title_id,
        take,
        program: opts.program,
        keep_base: opts.keep_base,
    };

    let mut noop = |_s: &str, _d: u64, _t: u64| {};
    let cb: Progress<'_> = match progress {
        Some(p) => p,
        None => &mut noop,
    };
    let res = run_with_cancel(cancel, || raw::write_nup(&req, cb));
    if let Err(err) = res {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(ImportError::Cancelled);
        }
        return Err(map_err(err));
    }

    let bytes_written = std::fs::metadata(out_nup).map(|m| m.len()).unwrap_or(0);
    Ok(ImportResult {
        out_nup: out_nup.to_path_buf(),
        title_id: opts.base_title_id.clone(),
        bytes_written,
    })
}

/// Verifies a `.nup` container (superblock, TOC SHA-256, bounds) and optionally lists all entries.
pub fn verify_nup(nup: &Path, list_entries: bool) -> Result<VerifyReport, ImportError> {
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;
    raw::nup_files(nup, |path, size, offset, codec| {
        total_bytes = total_bytes.saturating_add(size);
        if list_entries {
            entries.push(NupEntry {
                path: path.to_string(),
                size,
                offset,
                codec: i32::from(codec),
            });
        }
        true
    })
    .map_err(|e| ImportError::Importer(e.to_string()))?;
    Ok(VerifyReport {
        nup_path: nup.to_path_buf(),
        entries,
        total_bytes,
    })
}

/// Extracts a raw (codec 0) file from a `.nup` container by selector path.
pub fn extract_nup_file(nup: &Path, entry_path: &str, out_file: &Path) -> Result<(), ImportError> {
    raw::nup_extract(nup, entry_path, out_file).map_err(|e| ImportError::Importer(e.to_string()))
}

/// Extracts a title's control icon to `out_png`.
pub fn extract_icon(
    input: &Path,
    title_id: Option<&str>,
    out_png: &Path,
    keys: &Path,
) -> Result<(), ImportError> {
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_keys(keys)?;
    raw::icon(input, title_id, 0, out_png).map_err(map_err)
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
    if inputs.is_empty() {
        return Err(ImportError::InvalidArg("no input files supplied".into()));
    }
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(ImportError::Cancelled);
    }
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_keys(keys)?;
    raw::set_threads(0);

    let input_bufs: Vec<PathBuf> = inputs.iter().map(|p| p.to_path_buf()).collect();
    let mut noop = |_s: &str, _d: u64, _t: u64| {};
    let cb: Progress<'_> = match progress {
        Some(p) => p,
        None => &mut noop,
    };
    let res = run_with_cancel(cancel, || {
        raw::extract_exefs(out_dir, &input_bufs, base_title_id, cb)
    });
    if let Err(err) = res {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(ImportError::Cancelled);
        }
        return Err(map_err(err));
    }
    Ok(())
}

/// Extracts shared system fonts from a firmware directory or zip archive into `out_dir`.
pub fn extract_firmware_fonts(firmware_dir: &Path, out_dir: &Path) -> Result<(), ImportError> {
    let _guard = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    raw::firmware_fonts(firmware_dir, out_dir).map_err(map_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use archives::nup::{NupBuildPackage, NupPackageKind, build_nup};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn pure_rust_importer_is_always_available() {
        assert!(is_native_available());
    }

    #[test]
    fn title_kind_round_trip() {
        assert_eq!(TitleKind::from_raw(RawTitleKind::Base), TitleKind::Base);
        assert_eq!(TitleKind::from_raw(RawTitleKind::Update), TitleKind::Update);
        assert_eq!(TitleKind::from_raw(RawTitleKind::AddOn), TitleKind::Dlc);
        assert_eq!(TitleKind::Base.as_str(), "base");
        assert_eq!(TitleKind::Update.as_str(), "update");
        assert_eq!(TitleKind::Dlc.as_str(), "dlc");
    }

    #[test]
    fn verify_nup_lists_synthetic_entries() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("pn_import_verify_{nanos}"));
        std::fs::create_dir_all(&d).unwrap();
        let nup_path = d.join("sample.nup");
        std::fs::write(
            &nup_path,
            build_nup(&[NupBuildPackage {
                title_id: 0x0100_0000_0000_0000,
                version: 0,
                kind: NupPackageKind::Base,
                flags: 0,
                exefs: &[("main", b"MAIN")],
                romfs: &[("data.bin", b"123456")],
            }]),
        )
        .unwrap();

        let report = verify_nup(&nup_path, true).expect("verify synthetic .nup");
        assert_eq!(report.total_bytes, 10);
        assert_eq!(report.entries.len(), 2);
        let summary_only = verify_nup(&nup_path, false).expect("verify without list");
        assert_eq!(summary_only.total_bytes, 10);
        assert!(summary_only.entries.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn pre_cancelled_import_returns_cancelled() {
        let flag = AtomicBool::new(true);
        let opts = ImportOptions::new("prod.keys", "0100000000000000");
        let err = import_to_nup(
            Path::new("out.nup"),
            &[Path::new("in.nsp")],
            &opts,
            Some(&flag),
            None,
        )
        .unwrap_err();
        assert!(matches!(err, ImportError::Cancelled));
    }

    #[test]
    fn run_with_cancel_unwinds_without_hanging_and_resets_cancel_flag() {
        let flag = AtomicBool::new(true);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_with_cancel(Some(&flag), || -> () {
                thread::sleep(Duration::from_millis(60));
                panic!("boom");
            });
        }));
        assert!(panicked.is_err());

        // Subsequent uncancelled run must see a clean (non-cancelled) state.
        let cleared = AtomicBool::new(false);
        let got = run_with_cancel(Some(&cleared), || 42);
        assert_eq!(got, 42);
    }
}
