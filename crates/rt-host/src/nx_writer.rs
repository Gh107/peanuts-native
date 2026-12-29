//! Choose the package carrying the application's metadata and pass the
//! selected trees to the writer. No node or callback survives this call.
use super::nx_flat::Node;
use core::ffi::{CStr, c_char, c_int, c_void};

#[repr(C)]
struct Package {
    kind: c_int,
    tid: u64,
    version: u32,
    flags: c_int,
    root: *const Node,
    selector: [c_char; 40],
    title: *const c_void,
    meta: *const u8,
    len: usize,
    cap: usize,
    offset: u64,
}
const _: () =
    assert!(core::mem::size_of::<Package>() == 112 && core::mem::offset_of!(Package, meta) == 80);
type Progress = Option<unsafe extern "C" fn(*mut c_void, *const c_char, i64, i64)>;
unsafe extern "C" {
    fn nx_err(fmt: *const c_char, ...);
}

/// Return 1 to use the existing NUP pipeline, 0 for a completed NX, -1 on error.
#[unsafe(no_mangle)]
unsafe extern "C" fn nx_write_packages(
    path: *const c_char,
    pk: *mut Package,
    count: c_int,
    metadata: unsafe extern "C" fn(*mut Package, c_int) -> c_int,
    progress: Progress,
    user: *mut c_void,
) -> c_int {
    // SAFETY: nximport owns count initialized packages and a terminated path.
    unsafe {
        let mut owner = 0;
        let mut newest = None;
        for i in 0..count {
            let p = &*pk.add(i as usize);
            if p.tid & 15 != 0 {
                continue;
            }
            if p.kind == 0 {
                owner = i;
                break;
            }
            if p.kind == 1 && newest.is_none_or(|v| p.version > v) {
                owner = i;
                newest = Some(p.version);
            }
        }
        for i in 0..count {
            if metadata(pk.add(i as usize), c_int::from(i == owner)) != 0 {
                return -1;
            }
        }
        let name = CStr::from_ptr(path).to_bytes();
        if !name.ends_with(b".nx.part") && !name.ends_with(b".nx") {
            return 1;
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (progress, user);
            nx_err(c"NX writer unavailable in this build".as_ptr());
            -1
        }
        #[cfg(target_os = "android")]
        android::run(path, pk, count as u32, progress, user)
    }
}

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use core::sync::atomic::{AtomicI32, Ordering};
    unsafe extern "C" {
        static nx_stop: AtomicI32;
        fn nx_node_read(node: *const Node, off: u64, dst: *mut u8, n: usize) -> c_int;
    }
    struct Job {
        packages: *const Package,
        done: i64,
        total: i64,
        progress: Progress,
        user: *mut c_void,
    }
    // Mirrors nx_romfs::nx::write's synchronous C ABI.
    #[repr(C)]
    struct Info {
        tid: u64,
        kind: u32,
        version: u32,
        meta: *const u8,
        len: usize,
    }
    #[repr(C)]
    struct Source {
        job: *mut Job,
        count: u32,
        package: unsafe extern "C" fn(*mut Job, u32, *mut Info) -> *const Node,
        child: unsafe extern "C" fn(
            *const Node,
            u32,
            *mut *const c_char,
            *mut u64,
            *mut c_int,
        ) -> *const Node,
        read: unsafe extern "C" fn(*mut Job, *const Node, u64, *mut u8, usize) -> c_int,
    }
    unsafe extern "C" fn package(j: *mut Job, i: u32, out: *mut Info) -> *const Node {
        unsafe {
            let p = &*(*j).packages.add(i as usize);
            out.write(Info {
                tid: p.tid,
                kind: p.kind as u32,
                version: p.version,
                meta: p.meta,
                len: p.len,
            });
            p.root
        }
    }
    unsafe extern "C" fn child(
        dir: *const Node,
        i: u32,
        name: *mut *const c_char,
        size: *mut u64,
        is_dir: *mut c_int,
    ) -> *const Node {
        unsafe {
            if i >= (*dir).nkids as u32 {
                return core::ptr::null();
            }
            let p = *(*dir).kids.add(i as usize);
            name.write((*p).name);
            size.write((*p).size);
            is_dir.write((*p).is_dir);
            p
        }
    }
    unsafe extern "C" fn read(
        j: *mut Job,
        f: *const Node,
        off: u64,
        dst: *mut u8,
        n: usize,
    ) -> c_int {
        unsafe {
            if nx_stop.load(Ordering::Acquire) != 0 {
                return -1;
            }
            if n == 0 {
                return 0;
            }
            if nx_node_read(f, off, dst, n) != 0 {
                return -1;
            }
            let prev = (*j).done;
            let done = prev.wrapping_add(n as i64);
            (*j).done = done;
            if done >> 20 != prev >> 20 || done == (*j).total {
                if let Some(report) = (*j).progress {
                    report((*j).user, c"NX".as_ptr(), done, (*j).total);
                }
            }
            0
        }
    }
    pub(super) unsafe fn run(
        path: *const c_char,
        packages: *const Package,
        count: u32,
        progress: Progress,
        user: *mut c_void,
    ) -> c_int {
        let mut job = Job {
            packages,
            progress,
            user,
            done: 0,
            total: 0,
        };
        let src = Source {
            job: &raw mut job,
            count,
            package,
            child,
            read,
        };
        unsafe { write((&raw const src).cast(), path, &raw mut job.total) }
    }
    type Writer =
        unsafe extern "C" fn(*const c_void, *const c_char, *mut c_char, usize, *mut i64) -> c_int;
    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlerror() -> *const c_char;
        fn dlclose(handle: *mut c_void) -> c_int;

    }
    pub(super) unsafe fn write(
        source: *const c_void,
        path: *const c_char,
        total: *mut i64,
    ) -> c_int {
        // SAFETY: nximport keeps the callback table, nodes and progress counter
        // alive until return. The symbol has the writer's C ABI in this same APK.
        unsafe {
            let lib = dlopen(c"libnx_romfs.so".as_ptr(), 2);
            let fmt = c"NX writer: %s".as_ptr();
            if lib.is_null() {
                nx_err(fmt, dlerror());
                return -1;
            }
            let entry = dlsym(lib, c"pn_nx_write_native".as_ptr());
            let result = if entry.is_null() {
                nx_err(fmt, dlerror());
                -1
            } else {
                let writer: Writer = core::mem::transmute(entry);
                let mut why = [0; 512];
                let code = writer(source, path, why.as_mut_ptr(), why.len(), total);
                if code != 0 {
                    nx_err(fmt, why.as_ptr());
                }
                code
            };
            dlclose(lib);
            result
        }
    }
}
