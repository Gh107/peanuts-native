// SPDX-License-Identifier: GPL-3.0-only
//! The game's GLSLC compiler and optional capture for offline translation (engine/host/hle_glslc.c).
#[cfg(target_os = "android")]
use super::guest_sym;
use rt_config::log::log;
use std::ffi::{OsStr, c_void};
use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Write};
use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn capture_dir() -> Option<PathBuf> {
    let dir = rt_config::env_store::glslc_capture()?;
    let dir = PathBuf::from(OsStr::from_bytes(dir.to_bytes()));
    let _ = DirBuilder::new().mode(0o755).create(&dir);
    log(format_args!(
        "glslc: run-time compile outputs are saved to {}",
        dir.display()
    ));
    Some(dir)
}

// The first word of the compiler object points to its status and output pointers.
// Only successful compilations without allocation errors have an output to read.
unsafe fn capture(obj: *const c_void, dir: &Path) {
    let results = unsafe { obj.cast::<*const *const u8>().read() };
    if results.is_null() {
        return;
    }
    let status = unsafe { *results };
    let out = unsafe { *results.add(1) };
    if status.is_null() || out.is_null() || unsafe { *status.add(12) == 0 || *status.add(13) != 0 }
    {
        return;
    }
    let magic = unsafe { out.cast::<u32>().read_unaligned() };
    let n = unsafe { out.add(0x44).cast::<u32>().read_unaligned() };
    if magic != 0x19866891 || !(0x48..=64 << 20).contains(&n) {
        log(format_args!(
            "[RED] glslc: unknown output header (magic {magic:#x} length {n:#x}), not saved"
        ));
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(out, n as usize) };
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    let path = dir.join(format!("{hash:016x}.glslc"));
    let result = match File::create_new(&path) {
        Ok(mut file) => file.write_all(bytes).inspect_err(|_| {
            // An incomplete capture must not block the next attempt.
            let _ = std::fs::remove_file(&path);
        }),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => log(format_args!(
            "glslc: saved a run-time compile output {} ({n} bytes)",
            path.display()
        )),
        Err(e) => log(format_args!(
            "[RED] glslc: cannot write {}: {e}",
            path.display()
        )),
    }
}

type Compiler = unsafe extern "C" fn(*mut c_void) -> u8;
unsafe extern "C" fn compile(obj: *mut c_void) -> u8 {
    static ORIGINAL: OnceLock<Compiler> = OnceLock::new();
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    let original = ORIGINAL.get_or_init(|| {
        let ptr = unsafe { guest_sym(c"glslcCompile".as_ptr()) };
        if ptr.is_null() {
            log(format_args!("FATAL glslcCompile missing"));
            std::process::abort()
        }
        unsafe { std::mem::transmute::<*mut c_void, Compiler>(ptr) }
    });
    let ok = unsafe { original(obj) };
    if ok != 0 {
        if let Some(dir) = DIR.get_or_init(capture_dir) {
            unsafe {
                capture(obj, dir);
            }
        }
    }
    ok
}

// Returned indirectly in x8. The SDK writes 0x34 bytes; only the first four words are needed.
#[repr(C)]
struct Version {
    api: [u32; 2],
    gpu: [i32; 2],
    rest: [std::mem::MaybeUninit<u32>; 12],
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dm_glslc_gpu_code(major: *mut i32, minor: *mut i32) -> i32 {
    // Only a recursive query from the guest itself should see zero during initialization.
    static VERSION: OnceLock<[i32; 2]> = OnceLock::new();
    thread_local! { static QUERYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    let gpu = if QUERYING.get() {
        [0, 0]
    } else {
        *VERSION.get_or_init(|| {
            QUERYING.set(true);
            let version = guest_version();
            QUERYING.set(false);
            version
        })
    };
    unsafe {
        *major = gpu[0];
        *minor = gpu[1];
    }
    i32::from(gpu[0] > 0)
}

fn guest_version() -> [i32; 2] {
    let ptr = unsafe { guest_sym(c"glslcGetVersion".as_ptr()) };
    if ptr.is_null() {
        return [0, 0];
    }
    let get = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> Version>(ptr) };
    let v = unsafe { get() };
    log(format_args!(
        "glslc: GLSLC API {}.{}, GPU code version {}.{}",
        v.api[0], v.api[1], v.gpu[0], v.gpu[1]
    ));
    v.gpu
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_glslc_force: [super::ForceEntry; 1] = [
    super::ForceEntry {
        name: c"glslcCompile".as_ptr(),
        function: compile as *const c_void,
        why: c"run-time GLSL compile (the game's own GLSLC compiles as usual; with DM_GLSLC_CAPTURE the outputs are saved to disk for offline translation)".as_ptr(),
    },
];

#[cfg(not(target_os = "android"))]
unsafe fn guest_sym(name: *const std::ffi::c_char) -> *mut c_void {
    extern "C" fn failed(_: *mut c_void) -> u8 {
        0
    }
    extern "C" fn version() -> Version {
        let (mut a, mut b) = (-1, -1);
        assert_eq!(unsafe { dm_glslc_gpu_code(&mut a, &mut b) }, 0);
        assert_eq!((a, b), (0, 0));
        Version {
            api: [1, 2],
            gpu: [7, 8],
            rest: [std::mem::MaybeUninit::uninit(); 12],
        }
    }
    match unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() {
        b"glslcCompile" => failed as *mut c_void,
        b"glslcGetVersion" => version as *mut c_void,
        _ => std::ptr::null_mut(),
    }
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn gpu_version() {
    let (mut a, mut b) = (0, 0);
    for _ in 0..2 {
        assert_eq!(unsafe { dm_glslc_gpu_code(&mut a, &mut b) }, 1);
        assert_eq!((a, b), (7, 8));
    }
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn capture_output() {
    assert_eq!(unsafe { compile(std::ptr::null_mut()) }, 0);
    let dir = std::env::temp_dir().join(format!("pn-glslc-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut out = [0u8; 72];
    out[..4].copy_from_slice(&0x19866891u32.to_le_bytes());
    let save = |success, error, bytes: &[u8]| {
        let mut status = [0u8; 14];
        status[12] = success;
        status[13] = error;
        let pair = [status.as_ptr(), bytes.as_ptr()];
        let ptr = pair.as_ptr();
        unsafe {
            capture((&raw const ptr).cast(), &dir);
        }
    };
    for n in [0x47u32, (64 << 20) + 1] {
        out[68..].copy_from_slice(&n.to_le_bytes());
        save(1, 0, &out);
    }
    out[68] = 72;
    out[71] = 0;
    save(0, 0, &out);
    save(1, 1, &out);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    save(1, 0, &out);
    let file = dir.join("b0ac3b8612d1124d.glslc");
    assert_eq!(std::fs::read(&file).unwrap(), out);
    std::fs::write(&file, b"keep").unwrap();
    save(1, 0, &out);
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    std::fs::remove_dir_all(dir).unwrap();
}
