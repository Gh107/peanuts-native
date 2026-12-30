// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Cross-platform OS dynamic loader for `libdmsh_xlate.{dll,so,dylib}` and
//! `libSPIRV-Tools-shared.{dll,so,dylib}` without external `libloading` crate.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::ShaderChainError;

/// Returns true if `path` names a platform shared library (`.dll`, `.so`, `.dylib`).
pub fn is_shared_lib_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "dll" | "so" | "dylib"))
}

// ---- Minimal audited OS dynamic loader (zero external crate dependency)

#[cfg(unix)]
mod sys {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const RTLD_NOW: c_int = 2;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    pub struct RawHandle(pub *mut c_void);

    unsafe impl Send for RawHandle {}
    unsafe impl Sync for RawHandle {}

    pub fn load(path: &Path) -> Result<RawHandle, String> {
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| format!("library path contains NUL byte: {}", path.display()))?;
        // SAFETY: `c_path` is a valid NUL-terminated string; RTLD_NOW resolves symbols eagerly.
        let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            // SAFETY: dlerror returns NULL or a NUL-terminated diagnostic string.
            let err = unsafe {
                let p = dlerror();
                if p.is_null() {
                    "dlopen failed".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(format!("failed to load {}: {err}", path.display()));
        }
        Ok(RawHandle(handle))
    }

    pub fn symbol(handle: &RawHandle, name: &str) -> Result<*mut c_void, String> {
        let c_name =
            CString::new(name).map_err(|_| format!("symbol name contains NUL byte: {name}"))?;
        // SAFETY: `handle.0` is a live dlopen handle and `c_name` is NUL-terminated.
        let ptr = unsafe { dlsym(handle.0, c_name.as_ptr()) };
        if ptr.is_null() {
            return Err(format!("symbol not found: {name}"));
        }
        Ok(ptr)
    }

    impl Drop for RawHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `dlopen` and is closed once on Drop.
                unsafe {
                    dlclose(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::ffi::{CString, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
        fn FreeLibrary(h_module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    pub struct RawHandle(pub *mut c_void);

    unsafe impl Send for RawHandle {}
    unsafe impl Sync for RawHandle {}

    pub fn load(path: &Path) -> Result<RawHandle, String> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(format!("library path contains NUL: {}", path.display()));
        }
        wide.push(0);
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 Windows path.
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() };
            return Err(format!(
                "failed to load {} (Win32 error {code})",
                path.display()
            ));
        }
        Ok(RawHandle(handle))
    }

    pub fn symbol(handle: &RawHandle, name: &str) -> Result<*mut c_void, String> {
        let c_name =
            CString::new(name).map_err(|_| format!("symbol name contains NUL byte: {name}"))?;
        // SAFETY: `handle.0` is a live HMODULE and `c_name` is NUL-terminated ASCII.
        let ptr = unsafe { GetProcAddress(handle.0, c_name.as_ptr()) };
        if ptr.is_null() {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() };
            return Err(format!("symbol not found: {name} (Win32 error {code})"));
        }
        Ok(ptr)
    }

    impl Drop for RawHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `LoadLibraryW` and is freed once on Drop.
                unsafe {
                    FreeLibrary(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }
}

/// Owned handle to a dynamically loaded shared library with RAII unload on drop.
pub struct DynLib {
    path: PathBuf,
    handle: sys::RawHandle,
}

impl DynLib {
    pub fn open(path: &Path) -> Result<Self, ShaderChainError> {
        let handle = sys::load(path).map_err(ShaderChainError::DynLib)?;
        Ok(Self {
            path: path.to_path_buf(),
            handle,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Resolves a raw symbol pointer from the loaded library.
    ///
    /// # Safety
    /// Caller must cast the returned pointer only to the exact ABI signature exported by the library.
    pub unsafe fn get_symbol(&self, name: &str) -> Result<*mut c_void, ShaderChainError> {
        sys::symbol(&self.handle, name).map_err(ShaderChainError::DynLib)
    }
}

// ---- dmsh_xlate shared library wrapper

type XlateMainFn =
    unsafe extern "C" fn(argc: c_int, argv: *const *const c_char, log: *const c_char) -> c_int;

/// Output returned from a translator invocation.
#[derive(Debug, Clone)]
pub struct XlateOutput {
    pub return_code: i32,
    pub log: String,
}

/// Wrapper around `libdmsh_xlate.{dll,so,dylib}` exporting `dmsh_xlate_main`.
pub struct XlateLib {
    _lib: DynLib,
    main_fn: XlateMainFn,
}

unsafe impl Send for XlateLib {}
unsafe impl Sync for XlateLib {}

impl XlateLib {
    pub fn load(path: &Path) -> Result<Self, ShaderChainError> {
        let lib = DynLib::open(path)?;
        // SAFETY: `dmsh_xlate_main` has signature `(int, const char**, const char*) -> int`.
        let raw = unsafe { lib.get_symbol("dmsh_xlate_main")? };
        let main_fn: XlateMainFn = unsafe { std::mem::transmute(raw) };
        Ok(Self { _lib: lib, main_fn })
    }

    /// Runs `dmsh_xlate_main(argc, argv, log_path)`, reads the log file, and deletes it best-effort.
    pub fn invoke(&self, args: &[&str], log_path: &Path) -> Result<XlateOutput, ShaderChainError> {
        let c_args: Vec<CString> = args
            .iter()
            .map(|a| {
                CString::new(*a)
                    .map_err(|_| ShaderChainError::DynLib("xlate argument contains NUL".into()))
            })
            .collect::<Result<_, _>>()?;
        let argv: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        let log_str = log_path
            .to_str()
            .ok_or_else(|| ShaderChainError::DynLib("log path is not valid UTF-8".into()))?;
        let c_log = CString::new(log_str)
            .map_err(|_| ShaderChainError::DynLib("log path contains NUL".into()))?;
        let argc = c_int::try_from(argv.len())
            .map_err(|_| ShaderChainError::DynLib("too many xlate arguments".into()))?;
        // SAFETY: `argv` holds `argc` valid NUL-terminated pointers and `c_log` is NUL-terminated.
        let rc = unsafe { (self.main_fn)(argc, argv.as_ptr(), c_log.as_ptr()) };
        let log = fs::read(log_path)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let _ = fs::remove_file(log_path);
        Ok(XlateOutput {
            return_code: rc,
            log,
        })
    }
}

// ---- SPIRV-Tools shared library wrapper

#[repr(C)]
struct SpvBinary {
    code: *const u32,
    word_count: usize,
}

#[repr(C)]
struct SpvDiagnostic {
    line: usize,
    column: usize,
    index: usize,
    error: *const c_char,
    is_text_source: bool,
}

type SpvParseTargetEnvFn = unsafe extern "C" fn(text: *const c_char, env: *mut c_int) -> bool;
type SpvContextCreateFn = unsafe extern "C" fn(env: c_int) -> *mut c_void;
type SpvContextDestroyFn = unsafe extern "C" fn(ctx: *mut c_void);
type SpvValidatorOptionsCreateFn = unsafe extern "C" fn() -> *mut c_void;
type SpvValidatorOptionsDestroyFn = unsafe extern "C" fn(opts: *mut c_void);
type SpvValidateWithOptionsFn = unsafe extern "C" fn(
    ctx: *const c_void,
    opts: *const c_void,
    binary: *const SpvBinary,
    diagnostic: *mut *mut SpvDiagnostic,
) -> c_int;
type SpvDiagnosticDestroyFn = unsafe extern "C" fn(diagnostic: *mut SpvDiagnostic);
type SpvSoftwareVersionDetailsFn = unsafe extern "C" fn() -> *const c_char;

/// Loaded `libSPIRV-Tools-shared.{dll,so,dylib}` targeting `vulkan1.3`.
pub struct SpirvValLib {
    _lib: DynLib,
    target_env: c_int,
    version: String,
    ctx_create: SpvContextCreateFn,
    ctx_destroy: SpvContextDestroyFn,
    opt_create: SpvValidatorOptionsCreateFn,
    opt_destroy: SpvValidatorOptionsDestroyFn,
    validate_with_options: SpvValidateWithOptionsFn,
    diag_destroy: SpvDiagnosticDestroyFn,
}

unsafe impl Send for SpirvValLib {}
unsafe impl Sync for SpirvValLib {}

impl SpirvValLib {
    pub fn load(path: &Path) -> Result<Self, ShaderChainError> {
        let lib = DynLib::open(path)?;
        // SAFETY: symbol signatures match `spirv-tools/libspirv.h`.
        let parse_env: SpvParseTargetEnvFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvParseTargetEnv")?) };
        let ctx_create: SpvContextCreateFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvContextCreate")?) };
        let ctx_destroy: SpvContextDestroyFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvContextDestroy")?) };
        let opt_create: SpvValidatorOptionsCreateFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvValidatorOptionsCreate")?) };
        let opt_destroy: SpvValidatorOptionsDestroyFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvValidatorOptionsDestroy")?) };
        let validate_with_options: SpvValidateWithOptionsFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvValidateWithOptions")?) };
        let diag_destroy: SpvDiagnosticDestroyFn =
            unsafe { std::mem::transmute(lib.get_symbol("spvDiagnosticDestroy")?) };

        let mut env: c_int = 0;
        let env_str = CString::new("vulkan1.3").unwrap();
        // SAFETY: `env_str` is NUL-terminated and `env` is a valid stack pointer.
        if !unsafe { parse_env(env_str.as_ptr(), &mut env) } {
            return Err(ShaderChainError::DynLib(format!(
                "{}: no vulkan1.3 target environment",
                path.display()
            )));
        }

        let version = unsafe {
            match lib.get_symbol("spvSoftwareVersionDetailsString") {
                Ok(ptr) => {
                    let f: SpvSoftwareVersionDetailsFn = std::mem::transmute(ptr);
                    let s = f();
                    if s.is_null() {
                        "unknown".to_string()
                    } else {
                        CStr::from_ptr(s).to_string_lossy().trim().to_string()
                    }
                }
                Err(_) => "unknown".to_string(),
            }
        };

        Ok(Self {
            _lib: lib,
            target_env: env,
            version,
            ctx_create,
            ctx_destroy,
            opt_create,
            opt_destroy,
            validate_with_options,
            diag_destroy,
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Creates a per-thread validator context with RAII cleanup.
    pub fn create_context(self: &Arc<Self>) -> Result<SpirvValContext, ShaderChainError> {
        // SAFETY: `target_env` was produced by `spvParseTargetEnv`.
        let ctx = unsafe { (self.ctx_create)(self.target_env) };
        if ctx.is_null() {
            return Err(ShaderChainError::DynLib(
                "spvContextCreate returned NULL".into(),
            ));
        }
        // SAFETY: no preconditions.
        let opts = unsafe { (self.opt_create)() };
        if opts.is_null() {
            unsafe { (self.ctx_destroy)(ctx) };
            return Err(ShaderChainError::DynLib(
                "spvValidatorOptionsCreate returned NULL".into(),
            ));
        }
        Ok(SpirvValContext {
            lib: Arc::clone(self),
            ctx,
            opts,
        })
    }
}

struct DiagGuard {
    destroy: SpvDiagnosticDestroyFn,
    ptr: *mut SpvDiagnostic,
}

impl Drop for DiagGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` was allocated by `spvValidateWithOptions` and destroyed once.
            unsafe { (self.destroy)(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

/// Per-thread SPIRV-Tools validator context with RAII teardown.
pub struct SpirvValContext {
    lib: Arc<SpirvValLib>,
    ctx: *mut c_void,
    opts: *mut c_void,
}

impl SpirvValContext {
    /// Validates SPIR-V bytes for Vulkan 1.3. Returns `Ok(())` when valid or `Err(first_line)`.
    pub fn validate(&self, data: &[u8]) -> Result<(), String> {
        if data.len() % 4 != 0 || data.len() < 20 {
            return Err(format!("invalid SPIR-V byte length: {}", data.len()));
        }
        let words: Vec<u32> = data
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let bin = SpvBinary {
            code: words.as_ptr(),
            word_count: words.len(),
        };
        let mut diag: *mut SpvDiagnostic = std::ptr::null_mut();
        // SAFETY: `ctx`, `opts`, `bin`, and `diag` are valid for the duration of the call.
        let rc = unsafe { (self.lib.validate_with_options)(self.ctx, self.opts, &bin, &mut diag) };
        let guard = DiagGuard {
            destroy: self.lib.diag_destroy,
            ptr: diag,
        };
        if rc == 0 {
            return Ok(());
        }
        let msg = if !guard.ptr.is_null() {
            // SAFETY: non-null diagnostic allocated by `spvValidateWithOptions`.
            let d = unsafe { &*guard.ptr };
            let detail = if d.error.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(d.error) }
                    .to_string_lossy()
                    .into_owned()
            };
            format!("error: line {}: {detail}", d.index)
        } else {
            format!("spvValidateWithOptions returned {rc}")
        };
        let first_line = msg
            .lines()
            .next()
            .unwrap_or("spirv-val failed")
            .chars()
            .take(200)
            .collect();
        Err(first_line)
    }
}

impl Drop for SpirvValContext {
    fn drop(&mut self) {
        if !self.opts.is_null() {
            // SAFETY: `opts` was created by `spvValidatorOptionsCreate`.
            unsafe { (self.lib.opt_destroy)(self.opts) };
            self.opts = std::ptr::null_mut();
        }
        if !self.ctx.is_null() {
            // SAFETY: `ctx` was created by `spvContextCreate`.
            unsafe { (self.lib.ctx_destroy)(self.ctx) };
            self.ctx = std::ptr::null_mut();
        }
    }
}

/// Validation policy mirroring `vk_android_build.py` (`DMSH_VK_NO_VAL=1` lazy fallback).
pub enum ValidatorMode {
    /// Eagerly loaded SPIRV-Tools library.
    Library(Arc<SpirvValLib>),
    /// Validation disabled unconditionally (`DMSH_VK_NO_VAL=1`).
    Disabled,
    /// Skipped on the native fast-path; lazily loads `path` only on fallback paths.
    LazyFallback {
        path: Option<PathBuf>,
        loaded: Mutex<Option<Option<Arc<SpirvValLib>>>>,
    },
}

impl ValidatorMode {
    pub fn lazy_fallback(path: Option<PathBuf>) -> Self {
        Self::LazyFallback {
            path,
            loaded: Mutex::new(None),
        }
    }

    pub fn version_id(&self) -> &str {
        match self {
            Self::Library(lib) => lib.version(),
            Self::Disabled | Self::LazyFallback { .. } => "skipped",
        }
    }

    /// Returns a validator context when eager validation is active, else `None`.
    pub fn create_thread_context(&self) -> Result<Option<SpirvValContext>, ShaderChainError> {
        match self {
            Self::Library(lib) => Ok(Some(lib.create_context()?)),
            Self::Disabled | Self::LazyFallback { .. } => Ok(None),
        }
    }

    /// Validates a fallback module (lazily loading `path` if configured in `LazyFallback` mode).
    /// Load failures are returned as `Err` and are not cached as permanently skipped.
    pub fn validate_fallback(&self, data: &[u8]) -> Result<(), String> {
        match self {
            Self::Library(lib) => {
                let ctx = lib.create_context().map_err(|e| e.to_string())?;
                ctx.validate(data)
            }
            Self::Disabled => Ok(()),
            Self::LazyFallback { path, loaded } => {
                let Some(lib_path) = path.as_deref() else {
                    return Ok(());
                };
                let lib = {
                    let mut slot = loaded.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(Some(cached)) = slot.as_ref() {
                        Arc::clone(cached)
                    } else {
                        let newly_loaded =
                            Arc::new(SpirvValLib::load(lib_path).map_err(|e| e.to_string())?);
                        *slot = Some(Some(Arc::clone(&newly_loaded)));
                        newly_loaded
                    }
                };
                let ctx = lib.create_context().map_err(|e| e.to_string())?;
                ctx.validate(data)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_lib_extension_detection() {
        assert!(is_shared_lib_path(Path::new("libdmsh_xlate.so")));
        assert!(is_shared_lib_path(Path::new("libdmsh_xlate.dylib")));
        assert!(is_shared_lib_path(Path::new("dmsh_xlate.dll")));
        assert!(!is_shared_lib_path(Path::new("spirv-val")));
        assert!(!is_shared_lib_path(Path::new("dmsh_xlate.exe")));
    }

    #[test]
    fn missing_library_returns_clean_error() {
        let err = DynLib::open(Path::new("nonexistent_shader_chain_test_lib_12345.so"));
        assert!(matches!(err, Err(ShaderChainError::DynLib(_))));
    }

    #[test]
    fn validator_mode_disabled_and_lazy_fallback() {
        let dis = ValidatorMode::Disabled;
        assert_eq!(dis.version_id(), "skipped");
        assert!(dis.create_thread_context().unwrap().is_none());
        assert!(dis.validate_fallback(b"anything").is_ok());

        let lazy = ValidatorMode::lazy_fallback(None);
        assert_eq!(lazy.version_id(), "skipped");
        assert!(lazy.create_thread_context().unwrap().is_none());
        assert!(lazy.validate_fallback(b"anything").is_ok());
    }
}
