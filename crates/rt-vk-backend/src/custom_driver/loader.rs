// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The readiness probe may open Vulkan before the replay. Keep the loader (including a
//! failed attempt) for the process so both use the same adrenotools namespace.

use super::{
    PnVkbDriver, PnVkbDriverKind, pn_vkb_driver_library, pn_vkb_driver_place, pn_vkb_driver_tag,
    put, text,
};
use crate::driver_env::{driver_env, pn_vkb_ubwc_hint};
use core::ffi::{CStr, c_char, c_int, c_void};
use core::ptr::{null, null_mut};
use rt_gpu_hal::turnip_hints;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering::Relaxed},
};

struct Driver {
    handle: usize,
    tag: [c_char; 96],
    note: [c_char; 200],
    /// The library's path, with no links and no `..` in it.
    library: PathBuf,
    /// Why the system driver is used instead.
    failed: Option<String>,
}

impl Driver {
    /// Whether the library is in the process. libadrenotools gives a handle also for one that does not load, and its hook takes the
    /// system driver then. True only once Vulkan has made an instance, which is what loads the driver.
    fn runs(&self) -> bool {
        static SEEN: AtomicBool = AtomicBool::new(false);
        if self.handle == 0 {
            return false;
        }
        if !SEEN.load(Relaxed) {
            if !loaded(&self.library) {
                return false;
            }
            SEEN.store(true, Relaxed);
        }
        true
    }
}

/// Whether the system's linker has this library in the process. Asked of the linker and not of `/proc/self/maps`: on a phone with 16 KiB
/// pages a library built for 4 KiB can lie in memory without a name.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn loaded(library: &Path) -> bool {
    unsafe extern "C" fn look(
        info: *mut libc::dl_phdr_info,
        _size: usize,
        wanted: *mut c_void,
    ) -> c_int {
        // SAFETY: the linker's, for this call; the path below, which outlives it.
        let (name, wanted) = unsafe { ((*info).dlpi_name, &*wanted.cast::<&Path>()) };
        if name.is_null() {
            return 0;
        }
        // SAFETY: a C string of the linker's.
        let name = Path::new(OsStr::from_bytes(
            unsafe { CStr::from_ptr(name) }.to_bytes(),
        ));
        let same = name.file_name() == wanted.file_name()
            && (name == *wanted || name.canonicalize().is_ok_and(|n| n == *wanted));
        same.into()
    }
    let mut wanted = library;
    // SAFETY: `look` takes a `&Path`, as given here.
    unsafe { libc::dl_iterate_phdr(Some(look), (&raw mut wanted).cast()) != 0 }
}
/// Not known here (the desktop replay on macOS): as before.
#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn loaded(_library: &Path) -> bool {
    true
}

/// The driver asked for was opened, but the system's runs in its place.
pub(super) fn fell_back() -> bool {
    DRIVER.get().is_some_and(|d| d.handle != 0 && !d.runs())
}

static DRIVER: OnceLock<Driver> = OnceLock::new();

#[unsafe(no_mangle)]
pub extern "C" fn vka_driver_open() -> *mut c_void {
    DRIVER
        .get_or_init(|| {
            let mut driver = Driver {
                handle: 0,
                tag: [0; 96],
                note: [0; 200],
                library: PathBuf::new(),
                failed: None,
            };
            let mut added = Vec::new();
            if let Err(why) = driver.open(&mut added) {
                // Replay also reads TU_OQ_WFI directly. Do not give the fallback
                // driver settings added for the failed candidate.
                // Only the process's first open gets here: the launcher's readiness
                // check, before the host and its threads start. A process without
                // it opens the driver when the replay makes its device.
                for key in added {
                    // SAFETY: these keys are static NUL-terminated strings.
                    unsafe { libc::unsetenv(key.as_ptr()) };
                }
                let _ = writeln!(
                    std::io::stderr(),
                    "[dm] [RED] vk: DM_VK_DRIVER{why}: the system driver is used"
                );
                driver.note = [0; 200]; // of settings that are gone again
                driver.failed = Some(why);
            }
            driver
        })
        .handle as *mut c_void
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_driver_tag() -> *const c_char {
    DRIVER
        .get()
        .filter(|d| d.tag[0] != 0 && d.runs())
        .map_or(null(), |d| d.tag.as_ptr())
}

// The game log may not exist when the driver opens. Called when the device is made.
#[unsafe(no_mangle)]
pub extern "C" fn vka_driver_notes() {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let Some(d) = DRIVER.get().filter(|_| !LOGGED.swap(true, Relaxed)) else {
        return;
    };
    let mut log = std::io::stderr();
    if let Some(why) = &d.failed {
        let _ = writeln!(
            log,
            "[dm] [RED] vk: DM_VK_DRIVER{why}: the system driver is used"
        );
    } else if fell_back() {
        let _ = writeln!(
            log,
            "[dm] [RED] vk: DM_VK_DRIVER: {} does not load (logcat tag hook_impl says why): the system driver is used",
            d.library.display()
        );
    } else if d.note[0] != 0 {
        let _ = writeln!(log, "[dm] [vk] {}", String::from_utf8_lossy(text(&d.note)));
    }
}

// diag/host/live.rs reads live overrides and the game's default gates. The loader reads each
// switch at most once, so give vka_env_slow a fresh zeroed vka_envc (vka.h).
#[repr(C)]
struct EnvCache {
    generation: u32,
    value: f64,
}

fn switch(key: &CStr, default: f64) -> bool {
    unsafe extern "C" {
        fn vka_env_slow(cache: *mut EnvCache, key: *const c_char, default: f64) -> f64;
    }
    let mut cache = EnvCache {
        generation: 0,
        value: 0.0,
    };
    // SAFETY: the cache is private to this call and key is NUL-terminated.
    (unsafe { vka_env_slow(&mut cache, key.as_ptr(), default) } as c_int) != 0
}

fn system_version(mut file: impl Read) -> i32 {
    let mut buf = vec![0; 1 << 20];
    let mut keep = 0;
    while let Ok(n) = file.read(&mut buf[keep..]) {
        if n == 0 {
            break;
        }
        let len = keep + n;
        if let Some(v) = turnip_hints::system_version(&buf[..len]) {
            return v;
        }
        keep = len.min(8);
        buf.copy_within(len - keep..len, 0);
    }
    0
}

fn set_hint(added: &mut Vec<&'static CStr>, key: &'static CStr, value: &CStr) {
    // SAFETY: both strings are terminated. Only set defaults at driver startup.
    unsafe {
        if libc::getenv(key.as_ptr()).is_null()
            && libc::setenv(key.as_ptr(), value.as_ptr(), 0) == 0
        {
            added.push(key);
        }
    }
}

fn ubwc_hint(note: &mut [c_char], added: &mut Vec<&'static CStr>) {
    if std::env::var_os("FD_DEV_FEATURES").is_some() {
        put(
            note,
            &[b"Turnip: FD_DEV_FEATURES set by the environment, kept"],
        );
        return;
    }
    if !switch(c"DM_VK_TU_UBWC_HINT", 1.0) {
        put(
            note,
            &[b"Turnip: FD_DEV_FEATURES left alone (DM_VK_TU_UBWC_HINT=0)"],
        );
        return;
    }
    let mut model = [0u8; 64];
    if let Ok(mut file) = File::open("/sys/class/kgsl/kgsl-3d0/gpu_model") {
        let _ = file.read(&mut model[..63]);
    }
    let version = if turnip_hints::needs_ubwc_hint(&model) {
        File::open("/vendor/lib64/libGLESv2_adreno.so").map_or(0, system_version)
    } else {
        0
    };
    // SAFETY: model is terminated, note is writable and the hint is static.
    // Apply the loader's environment before the driver creates its first device.
    unsafe {
        let value = pn_vkb_ubwc_hint(
            model.as_ptr().cast(),
            version,
            note.as_mut_ptr(),
            note.len(),
        );
        if !value.is_null() {
            set_hint(added, turnip_hints::FEATURES, CStr::from_ptr(value));
        }
    }
}

fn hook_dir() -> Result<[c_char; 1024], String> {
    let mut hook = [0; 1024];
    if let Some(dir) = std::env::var_os("DM_VK_HOOKDIR").filter(|d| !d.is_empty()) {
        let bytes = dir.as_bytes();
        put(
            &mut hook,
            &[bytes, if bytes.ends_with(b"/") { b"" } else { b"/" }],
        );
        return Ok(hook);
    }
    // SAFETY: dladdr fills info on success. Our own library remains mapped.
    unsafe {
        let mut info = std::mem::MaybeUninit::uninit();
        if libc::dladdr(vka_driver_open as *const c_void, info.as_mut_ptr()) != 0 {
            let name = info.assume_init().dli_fname;
            if !name.is_null() {
                let bytes = CStr::from_ptr(name).to_bytes();
                if let Some(end) = bytes.iter().rposition(|&b| b == b'/') {
                    put(&mut hook, &[&bytes[..=end]]);
                    return Ok(hook);
                }
            }
        }
    }
    Err(": cannot tell where libnxhost.so is".into())
}

type OpenVulkan = unsafe extern "C" fn(
    c_int,
    c_int,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut *mut c_void,
) -> *mut c_void;

impl Driver {
    fn open(&mut self, added: &mut Vec<&'static CStr>) -> Result<(), String> {
        let Some(path) = std::env::var_os("DM_VK_DRIVER") else {
            return Ok(());
        };
        let value = CString::new(path.as_bytes()).expect("environment string");
        let mut d = PnVkbDriver::default();
        // SAFETY: the input is terminated and d is writable.
        let mut query_result_stride = 4u32;
        match unsafe { pn_vkb_driver_place(value.as_ptr(), &mut d) } {
            PnVkbDriverKind::System => return Ok(()),
            PnVkbDriverKind::NoPath => {
                return Err(format!("={}: not a full path", path.to_string_lossy()));
            }
            PnVkbDriverKind::Folder => {
                let mut name = [0; 1024];
                put(&mut name, &[path.as_bytes(), b"/meta.json"]);
                let mut meta = Vec::new();
                if let Ok(file) = File::open(OsStr::from_bytes(text(&name))) {
                    let _ = file.take(8191).read_to_end(&mut meta);
                }
                // SAFETY: meta covers its length, d is writable.
                if meta.is_empty()
                    || !unsafe { pn_vkb_driver_library(meta.as_ptr().cast(), meta.len(), &mut d) }
                {
                    return Err(format!(
                        "={}: no meta.json with a libraryName there",
                        path.to_string_lossy()
                    ));
                }
                query_result_stride = super::parse_query_result_stride(&meta);
            }
            PnVkbDriverKind::Library => {}
        }
        if d.shared {
            let _ = writeln!(
                std::io::stderr(),
                "[dm] [RED] vk: DM_VK_DRIVER={} is on shared storage, where libraries cannot be loaded: install the driver from the launcher (it goes into the app's private files)",
                path.to_string_lossy()
            );
        }
        let hook = hook_dir()?;
        if d.turnip {
            ubwc_hint(&mut self.note, added);
        }
        let name = String::from_utf8_lossy(text(&d.name));
        let hints = switch(c"DM_VK_PANVK_HINTS", 0.0);
        // SAFETY: d.name is terminated. The returned list and strings are static,
        // with a null key terminating the list. Never replace a user's setting.
        unsafe {
            let mut e = driver_env(
                &name,
                hints,
                d.supports_query_wait_skip,
                self.note.as_mut_ptr(),
                self.note.len(),
            );
            while !(*e).key.is_null() {
                set_hint(added, CStr::from_ptr((*e).key), CStr::from_ptr((*e).value));
                e = e.add(1);
            }
        }
        let dir = String::from_utf8_lossy(text(&d.dir));
        let hooks = String::from_utf8_lossy(text(&hook));
        // SAFETY: libnxadreno exports the libadrenotools ABI. Its constructor must
        // never run for the system driver. Both handles stay open for the process.
        unsafe {
            let lib = libc::dlopen(
                c"libnxadreno.so".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            let sym = if lib.is_null() {
                null_mut()
            } else {
                libc::dlsym(lib, c"adrenotools_open_libvulkan".as_ptr())
            };
            if sym.is_null() {
                let error = libc::dlerror();
                let why = if error.is_null() {
                    c"unknown error"
                } else {
                    CStr::from_ptr(error)
                };
                return Err(format!(
                    ": libnxadreno.so not loaded ({})",
                    why.to_string_lossy()
                ));
            }
            let open: OpenVulkan = std::mem::transmute(sym);
            const DRIVER_CUSTOM: c_int = 1;
            let handle = open(
                libc::RTLD_NOW,
                DRIVER_CUSTOM,
                null(),
                hook.as_ptr(),
                d.dir.as_ptr(),
                d.name.as_ptr(),
                null(),
                null_mut(),
            );
            if handle.is_null() {
                return Err(format!(
                    ": adrenotools could not load {dir}{name} (hooks in {hooks}; logcat tags adrenotools / hook_impl say why)"
                ));
            }
            // Only the loaded driver can advertise these capabilities.
            super::QUERY_WAIT_SKIP.store(d.supports_query_wait_skip, Relaxed);
            super::HOST_PTR_IMPORT.store(d.supports_host_ptr_import, Relaxed);
            super::QUERY_RESULT_STRIDE.store(query_result_stride, Relaxed);
            self.handle = handle as usize;
            let library =
                Path::new(OsStr::from_bytes(text(&d.dir))).join(OsStr::from_bytes(text(&d.name)));
            self.library = library.canonicalize().unwrap_or(library);
            pn_vkb_driver_tag(&d, self.tag.as_mut_ptr(), self.tag.len());
        }
        let tag = String::from_utf8_lossy(text(&self.tag));
        let _ = writeln!(
            std::io::stderr(),
            "[dm] [vk] custom GPU driver: {dir}{name} (hooks in {hooks}), pipeline cache tag: {tag}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_across_reads() {
        let mut bytes = vec![0; (1 << 20) - 3];
        bytes.extend_from_slice(b"V@0863.");
        assert_eq!(system_version(&bytes[..]), 863);
        assert_eq!(system_version(&b"unknown"[..]), 0);
    }
}
