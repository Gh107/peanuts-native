// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

#![allow(clippy::missing_safety_doc)]

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod platform {
    use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
    use std::cell::UnsafeCell;
    use std::collections::HashSet;
    use std::ptr;
    use std::slice;
    #[cfg(feature = "native-replay")]
    use std::sync::Once;
    #[cfg(target_os = "linux")]
    use std::sync::atomic::AtomicI32;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    #[cfg(target_os = "linux")]
    const CLOCK_MONOTONIC: c_int = 1;
    #[cfg(target_os = "macos")]
    const CLOCK_MONOTONIC: c_int = 6;
    #[cfg(target_os = "linux")]
    const TIMER_ABSTIME: c_int = 1;
    #[cfg(target_os = "linux")]
    const EINTR: c_int = 4;
    #[cfg(target_os = "linux")]
    const SC_PAGESIZE: c_int = 30;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }

    #[cfg(target_os = "linux")]
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Iovec {
        iov_base: *mut c_void,
        iov_len: usize,
    }

    unsafe extern "C" {
        fn clock_gettime(clockid: c_int, tp: *mut Timespec) -> c_int;
    }

    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        fn clock_nanosleep(
            clockid: c_int,
            flags: c_int,
            req: *const Timespec,
            rem: *mut Timespec,
        ) -> c_int;
        fn sysconf(name: c_int) -> i64;
        fn getpid() -> i32;
        fn process_vm_readv(
            pid: i32,
            local_iov: *const Iovec,
            liovcnt: c_ulong,
            remote_iov: *const Iovec,
            riovcnt: c_ulong,
            flags: c_ulong,
        ) -> isize;
    }

    // macOS: Mach calls for the memory read and the footprint
    #[cfg(target_os = "macos")]
    #[repr(C)]
    #[derive(Default)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: [i32; 2],
        system_time: [i32; 2],
        policy: i32,
        suspend_count: i32,
    }

    #[cfg(target_os = "macos")]
    const MACH_TASK_BASIC_INFO: c_int = 20;

    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        static mach_task_self_: c_uint;
        fn vm_read_overwrite(
            task: c_uint,
            address: usize,
            size: usize,
            data: usize,
            outsize: *mut usize,
        ) -> c_int;
        fn task_info(task: c_uint, flavor: c_int, info: *mut c_int, count: *mut c_uint) -> c_int;
    }

    #[cfg(feature = "native-replay")]
    unsafe extern "C" {
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    }

    fn note(name: &str) {
        static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
        let mut set = seen.lock().unwrap_or_else(|e| e.into_inner());
        if set.insert(name.to_owned()) {
            eprintln!("[RED] desktop-host: stub {name} called");
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn desktop_stub_note(name: *const c_char) {
        if name.is_null() {
            return;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name) };
        if let Ok(name) = name.to_str() {
            note(name);
        }
    }

    unsafe fn write_c_string(out: *mut c_char, n: usize, s: &str) {
        if out.is_null() || n == 0 {
            return;
        }
        let bytes = s.as_bytes();
        let k = bytes.len().min(n - 1);
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), k);
            *out.add(k) = 0;
        }
    }

    #[unsafe(no_mangle)]
    pub static mut g_t0_ns: u64 = 0;

    // DM_HITCH_DUMP's clock: engine/host/hle_thread.c owns the hitch dump thread and this
    // variable, and desktop-host's Rust platform layer does not compile that host unit. The
    // replay's present path (vka_present.c) still stores it after vkQueuePresentKHR.
    #[unsafe(no_mangle)]
    pub static dm_present_ns: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

    pub fn init_runtime() {
        let t = plat_abs_time();
        unsafe {
            g_t0_ns = t;
        }
    }

    #[cfg(feature = "native-replay")]
    #[allow(clippy::all, dead_code, clashing_extern_declarations)]
    mod rt_keep {
        include!(concat!(env!("OUT_DIR"), "/rt_keep.rs"));
    }
    // the runtime crates the C replay calls: each is linked so rt_keep finds its exports
    #[cfg(feature = "native-replay")]
    use rt_companion as _;
    #[cfg(feature = "native-replay")]
    use rt_config as _;
    #[cfg(feature = "native-replay")]
    use rt_framegen as _;
    #[cfg(feature = "native-replay")]
    use rt_gpu_hal as _;
    #[cfg(feature = "native-replay")]
    use rt_horizon as _;
    #[cfg(feature = "native-replay")]
    use rt_memory as _;
    #[cfg(feature = "native-replay")]
    use rt_nvn as _;
    #[cfg(feature = "native-replay")]
    use rt_pso as _;
    #[cfg(feature = "native-replay")]
    use rt_rendergraph as _;
    #[cfg(feature = "native-replay")]
    use rt_scheduler as _;
    #[cfg(feature = "native-replay")]
    use rt_texture as _;
    #[cfg(feature = "native-replay")]
    use rt_vk_backend as _;

    #[cfg(feature = "native-replay")]
    #[allow(clippy::fn_to_numeric_cast, function_casts_as_integer)]
    pub fn keep_rt_symbols() {
        let keep = [
            plat_slots_own as *const () as usize,
            crash_install as *const () as usize,
            rt_framegen::vka_fps_fg as *const () as usize,
            rt_framegen::vka_fps_note as *const () as usize,
            rt_framegen::nxhost_fps as *const () as usize,
        ];
        #[cfg(unix)]
        let keep_unix = [
            rt_pso::vka_shlib_check_abi as *const () as usize,
            rt_pso::vka_shlib_open_abi as *const () as usize,
            rt_pso::vka_shlib_close as *const () as usize,
            rt_pso::vka_shlib_decode as *const () as usize,
            rt_pso::vka_shlib_str as *const () as usize,
            rt_pso::vka_shlib_find as *const () as usize,
            rt_pso::vka_shlib_module as *const () as usize,
            rt_pso::vka_shlib_entry_hash as *const () as usize,
        ];
        #[cfg(unix)]
        std::hint::black_box((keep, keep_unix, &rt_keep::KEEP));
        #[cfg(not(unix))]
        std::hint::black_box((keep, &rt_keep::KEEP));
    }

    #[cfg(not(feature = "native-replay"))]
    pub fn keep_rt_symbols() {}

    // ---- Time ----
    #[unsafe(no_mangle)]
    pub extern "C" fn plat_clock_ns(clock: c_int) -> u64 {
        let mut ts = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let r = unsafe { clock_gettime(clock, &mut ts) };
        if r != 0 {
            return 0;
        }
        (ts.tv_sec as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(ts.tv_nsec as u64)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn now_ns() -> u64 {
        plat_clock_ns(CLOCK_MONOTONIC)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn guest_ns() -> u64 {
        now_ns()
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn plat_abs_time() -> u64 {
        plat_clock_ns(CLOCK_MONOTONIC)
    }

    #[repr(C)]
    pub struct PlatTimebase {
        numer: u32,
        denom: u32,
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_timebase(tb: *mut PlatTimebase) {
        if !tb.is_null() {
            unsafe {
                (*tb).numer = 1;
                (*tb).denom = 1;
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_wait_until(abs: u64) {
        // no clock_nanosleep on macOS: sleep the rest (std::thread::sleep resumes after a signal)
        let now = plat_abs_time();
        if abs > now {
            std::thread::sleep(std::time::Duration::from_nanos(abs - now));
        }
    }

    #[cfg(target_os = "linux")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_wait_until(abs: u64) {
        let ts = Timespec {
            tv_sec: (abs / 1_000_000_000) as i64,
            tv_nsec: (abs % 1_000_000_000) as i64,
        };
        loop {
            let r =
                unsafe { clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &ts, ptr::null_mut()) };
            if r != EINTR {
                break;
            }
        }
    }

    // ---- Memory ----
    #[cfg(target_os = "macos")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> c_int {
        if len == 0 {
            return 0;
        }
        if out.is_null() || addr == 0 {
            return -1;
        }
        // a read that fails instead of faulting, as process_vm_readv on Linux
        let mut got: usize = 0;
        let r = unsafe {
            vm_read_overwrite(mach_task_self_, addr as usize, len, out as usize, &mut got)
        };
        if r == 0 && got == len { 0 } else { -1 }
    }

    #[cfg(target_os = "linux")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> c_int {
        if len == 0 {
            return 0;
        }
        if out.is_null() || addr == 0 {
            return -1;
        }
        let local = Iovec {
            iov_base: out,
            iov_len: len,
        };
        let remote = Iovec {
            iov_base: addr as *mut c_void,
            iov_len: len,
        };
        let n = unsafe { process_vm_readv(getpid(), &local, 1, &remote, 1, 0) };
        if n == len as isize { 0 } else { -1 }
    }

    #[cfg(target_os = "macos")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_footprint_bytes() -> i64 {
        // the resident size, as /proc/self/statm's on Linux
        let mut info = MachTaskBasicInfo::default();
        let mut count = (std::mem::size_of::<MachTaskBasicInfo>() / 4) as c_uint;
        let r = unsafe {
            task_info(
                mach_task_self_,
                MACH_TASK_BASIC_INFO,
                (&mut info as *mut MachTaskBasicInfo).cast(),
                &mut count,
            )
        };
        if r == 0 {
            info.resident_size as i64
        } else {
            -1
        }
    }

    #[cfg(target_os = "linux")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_footprint_bytes() -> i64 {
        let Ok(text) = std::fs::read_to_string("/proc/self/statm") else {
            return -1;
        };
        let mut it = text.split_whitespace();
        let Some(total) = it.next().and_then(|v| v.parse::<u64>().ok()) else {
            return -1;
        };
        let Some(rss) = it.next().and_then(|v| v.parse::<u64>().ok()) else {
            return -1;
        };
        let _ = total;
        let page = unsafe { sysconf(SC_PAGESIZE) };
        let page = if page > 0 { page as u64 } else { 4096 };
        rss.wrapping_mul(page) as i64
    }

    #[cfg(target_os = "macos")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_maps_count(max: *mut c_int) -> c_int {
        // no mapping count on macOS: unknown, as a failed read on Linux
        if !max.is_null() {
            unsafe {
                *max = 0;
            }
        }
        -1
    }

    #[cfg(target_os = "linux")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_maps_count(max: *mut c_int) -> c_int {
        static CACHED_MAX: AtomicI32 = AtomicI32::new(0);
        if !max.is_null() {
            let mut m = CACHED_MAX.load(Ordering::Relaxed);
            if m == 0 {
                m = std::fs::read_to_string("/proc/sys/vm/max_map_count")
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .filter(|v| *v > 0)
                    .unwrap_or(65530);
                CACHED_MAX.store(m, Ordering::Relaxed);
            }
            unsafe {
                *max = m;
            }
        }
        let Ok(text) = std::fs::read_to_string("/proc/self/maps") else {
            return -1;
        };
        text.bytes().filter(|b| *b == b'\n').count() as c_int
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_mem_name_guest(_p: *mut c_void, _n: usize) {
        note("plat_mem_name_guest");
    }

    // ---- Guest thread slots ----
    thread_local! {
        static THREAD_SLOTS: UnsafeCell<[usize; 4]> = const { UnsafeCell::new([0; 4]) };
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn plat_slots_own() -> *mut c_void {
        THREAD_SLOTS.with(|slots| slots.get() as *mut c_void)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_qos_of(_t: usize) -> c_int {
        note("plat_qos_of");
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_thread_self_system_ns() -> i64 {
        note("plat_thread_self_system_ns");
        0
    }

    // The C replay registers its entries in ELF sections (PLAT_TABLE in engine/host/plat/plat.h):
    // swhle (libc passthroughs) and swforce (forced HLE takeovers).
    // The linker bounds each section with __start_<name>/__stop_<name>; a weak declaration lets a
    // binary without the section resolve them to null instead of failing the link.
    #[cfg(target_os = "linux")]
    mod section_bounds {
        core::arch::global_asm!(
            ".weak __start_swhle",
            ".weak __stop_swhle",
            ".weak __start_swforce",
            ".weak __stop_swforce",
        );
        unsafe extern "C" {
            static __start_swhle: u8;
            static __stop_swhle: u8;
            static __start_swforce: u8;
            static __stop_swforce: u8;
        }
        pub(super) fn bounds(name: &[u8]) -> (*const u8, *const u8) {
            match name {
                b"swhle" => (
                    core::ptr::addr_of!(__start_swhle),
                    core::ptr::addr_of!(__stop_swhle),
                ),
                b"swforce" => (
                    core::ptr::addr_of!(__start_swforce),
                    core::ptr::addr_of!(__stop_swforce),
                ),
                _ => (core::ptr::null(), core::ptr::null()),
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_table(name: *const c_char, size: *mut c_ulong) -> *const c_void {
        let (b, e) = if name.is_null() {
            (ptr::null(), ptr::null())
        } else {
            let bytes = unsafe { std::ffi::CStr::from_ptr(name).to_bytes() };
            section_bounds::bounds(bytes)
        };
        let n = if !b.is_null() && (e as usize) > (b as usize) {
            (e as usize - b as usize) as c_ulong
        } else {
            0
        };
        if !size.is_null() {
            unsafe {
                *size = n;
            }
        }
        if n == 0 {
            ptr::null()
        } else {
            b as *const c_void
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_table(_name: *const c_char, size: *mut c_ulong) -> *const c_void {
        note("plat_table");
        if !size.is_null() {
            unsafe {
                *size = 0;
            }
        }
        ptr::null()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_device_model(out: *mut c_char, n: usize) {
        unsafe {
            write_c_string(
                out,
                n,
                if cfg!(target_os = "macos") {
                    "arm64 macOS"
                } else if cfg!(target_arch = "aarch64") {
                    "aarch64 Linux"
                } else {
                    "x86_64 Linux"
                },
            );
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_build_commit(out: *mut c_char, n: usize) {
        let Ok(commit) = std::env::var("DM_BUILD_COMMIT") else {
            return;
        };
        if commit.is_empty() {
            return;
        }
        unsafe {
            write_c_string(out, n, &commit);
        }
    }

    // ---- SHA-256 ----
    const SHA_K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    #[repr(C)]
    struct Sha256State {
        h: [u32; 8],
        len: u64,
        buf: [u8; 64],
        nbuf: u32,
    }

    const _: () = assert!(core::mem::size_of::<Sha256State>() <= 16 * 8);

    fn sha_block(s: &mut Sha256State, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = s.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        s.h[0] = s.h[0].wrapping_add(a);
        s.h[1] = s.h[1].wrapping_add(b);
        s.h[2] = s.h[2].wrapping_add(c);
        s.h[3] = s.h[3].wrapping_add(d);
        s.h[4] = s.h[4].wrapping_add(e);
        s.h[5] = s.h[5].wrapping_add(f);
        s.h[6] = s.h[6].wrapping_add(g);
        s.h[7] = s.h[7].wrapping_add(h);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_sha256_init(c: *mut c_void) {
        if c.is_null() {
            return;
        }
        let s = unsafe { &mut *(c as *mut Sha256State) };
        *s = Sha256State {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            len: 0,
            buf: [0; 64],
            nbuf: 0,
        };
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_sha256_update(c: *mut c_void, data: *const c_void, n: usize) {
        if c.is_null() || (data.is_null() && n > 0) {
            return;
        }
        let s = unsafe { &mut *(c as *mut Sha256State) };
        let bytes = if n == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(data as *const u8, n) }
        };
        s.len = s.len.wrapping_add(n as u64);
        let mut pos = 0usize;
        if s.nbuf > 0 {
            let have = s.nbuf as usize;
            let k = (64 - have).min(bytes.len());
            s.buf[have..have + k].copy_from_slice(&bytes[..k]);
            s.nbuf += k as u32;
            pos += k;
            if s.nbuf == 64 {
                let block = s.buf;
                sha_block(s, &block);
                s.nbuf = 0;
            }
        }
        while pos + 64 <= bytes.len() {
            let block: [u8; 64] = bytes[pos..pos + 64].try_into().unwrap();
            sha_block(s, &block);
            pos += 64;
        }
        if pos < bytes.len() {
            let rest = bytes.len() - pos;
            s.buf[..rest].copy_from_slice(&bytes[pos..]);
            s.nbuf = rest as u32;
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_sha256_final(out: *mut u8, c: *mut c_void) {
        if out.is_null() || c.is_null() {
            return;
        }
        let s = unsafe { &mut *(c as *mut Sha256State) };
        let bits = s.len.wrapping_mul(8);
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let nbuf = s.nbuf as usize;
        let k = if nbuf < 56 { 56 - nbuf } else { 120 - nbuf };
        pad[k..k + 8].copy_from_slice(&bits.to_be_bytes());
        unsafe {
            plat_sha256_update(c, pad.as_ptr() as *const c_void, k + 8);
        }
        let mut md = [0u8; 32];
        for (i, word) in s.h.iter().enumerate() {
            md[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
        }
        unsafe {
            ptr::copy_nonoverlapping(md.as_ptr(), out, 32);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn plat_sha256(data: *const c_void, n: usize, out: *mut u8) {
        let mut state = Sha256State {
            h: [0; 8],
            len: 0,
            buf: [0; 64],
            nbuf: 0,
        };
        unsafe {
            plat_sha256_init(&mut state as *mut Sha256State as *mut c_void);
            plat_sha256_update(&mut state as *mut Sha256State as *mut c_void, data, n);
            plat_sha256_final(out, &mut state as *mut Sha256State as *mut c_void);
        }
    }

    // ---- NVN GL interop (crates/rt-nvn/src/host/textures.rs) ----
    // The replay's GL layer, vka_gl.c, needs EGL and is left out of this build. Since the NVN
    // split (#3472) the NVN files call it with no weak defaults, so these answer as a build
    // without a GL layer: no shareable GL texture, no GL fence.
    // vka_gl.c also owns this flag (read by vka_dev.c's tail check); no GL texture is ever
    // bound here, so it stays clear.
    #[unsafe(no_mangle)]
    pub static vka_gl_any_bind: core::sync::atomic::AtomicI32 =
        core::sync::atomic::AtomicI32::new(0);

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_tex_desc(_name: u32, _d: *mut c_void) -> c_int {
        note("nvn_gl_tex_desc");
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_tex_bind(_serial: u64, _name: u32) {
        note("nvn_gl_tex_bind");
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_tex_release(_serial: u64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_sync_from_gl(_glsync: *const c_void) -> u64 {
        note("nvn_gl_sync_from_gl");
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_sync_wait(_h: u64, _timeout_ns: u64) -> c_int {
        note("nvn_gl_sync_wait");
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_sync_free(_h: u64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nvn_gl_sync_to_gl(_fence: u64, _fenced: u32) -> u64 {
        note("nvn_gl_sync_to_gl");
        0
    }

    // ---- Host services (explicit headless stubs) ----
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_backtrace(_fp: u64) {
        note("dm_backtrace");
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_cheats_present() {
        // No cheat menu in desktop-host.
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_detclock_enabled() -> c_int {
        // The host clock is the only clock; no deterministic simulation clock.
        0
    }

    // ---- Page-fault and host pre-write hooks (engine/host/crash.c on Android) ----
    // rt-memory dirty/host.rs registers one of each when the first memory pool starts: a write into a
    // write-protected texture page raises SIGSEGV and the fault hook clears the protection, and
    // a host read()/write() into protected guest memory (a system call returns EFAULT rather
    // than raising a signal) calls the pre-write hooks first.
    const MAX_FAULT_HOOKS: usize = 8;
    type FaultHook = unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int;
    type WritePrepHook = unsafe extern "C" fn(*mut c_void, usize);
    static FAULT_HOOKS: [AtomicUsize; MAX_FAULT_HOOKS] =
        [const { AtomicUsize::new(0) }; MAX_FAULT_HOOKS];
    static N_FAULT_HOOKS: AtomicUsize = AtomicUsize::new(0);
    static PREP_HOOKS: [AtomicUsize; MAX_FAULT_HOOKS] =
        [const { AtomicUsize::new(0) }; MAX_FAULT_HOOKS];
    static N_PREP_HOOKS: AtomicUsize = AtomicUsize::new(0);

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_fault_explain_register(
        _hook: Option<unsafe extern "C" fn(*mut c_void)>,
    ) {
        // No crash report in desktop-host: the hooks are diagnostic there.
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_fault_hook_register(hook: Option<FaultHook>) {
        let n = N_FAULT_HOOKS.fetch_add(1, Ordering::AcqRel);
        assert!(n < MAX_FAULT_HOOKS, "too many page fault hooks");
        FAULT_HOOKS[n].store(
            hook.map_or(0, |f| f as *const () as usize),
            Ordering::Release,
        );
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_game_imports(_prefix: *const c_char) -> c_int {
        // Headless replay has no game modules to load.
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_guest_read_mapped(
        dst: *mut c_void,
        addr: usize,
        len: usize,
    ) -> u64 {
        if len == 0 {
            return 0;
        }
        if dst.is_null() || addr == 0 {
            return len.div_ceil(4096) as u64;
        }
        if unsafe { plat_mem_read(addr as u64, dst, len) } == 0 {
            0
        } else {
            unsafe {
                ptr::write_bytes(dst as *mut u8, 0, len);
            }
            len.div_ceil(4096) as u64
        }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn dm_guest_unmapped(_addr: usize, _len: usize) -> u64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_guest_write_prep_register(hook: Option<WritePrepHook>) {
        let n = N_PREP_HOOKS.fetch_add(1, Ordering::AcqRel);
        assert!(n < MAX_FAULT_HOOKS, "too many host pre-write hooks");
        PREP_HOOKS[n].store(
            hook.map_or(0, |f| f as *const () as usize),
            Ordering::Release,
        );
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_guest_write_prepare(addr: *mut c_void, len: usize) {
        let n = N_PREP_HOOKS.load(Ordering::Acquire).min(MAX_FAULT_HOOKS);
        for hook in PREP_HOOKS.iter().take(n) {
            let f = hook.load(Ordering::Acquire);
            if f != 0 {
                let f: WritePrepHook = unsafe { core::mem::transmute(f) };
                unsafe { f(addr, len) };
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_host_shutdown(why: *const c_char) {
        note("dm_host_shutdown");
        let why = if why.is_null() {
            "unknown".to_string()
        } else {
            unsafe { std::ffi::CStr::from_ptr(why) }
                .to_string_lossy()
                .into_owned()
        };
        eprintln!("[RED] desktop-host: shutdown requested: {why}");
        std::process::exit(1);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_module_dir() -> *const c_char {
        // No game module directory.
        static EMPTY: [u8; 1] = [0];
        EMPTY.as_ptr() as *const c_char
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_vi_frame_queued(_frame: u64) {
        // No VI layer history in desktop-host.
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_vi_layer_crop(crop: *mut c_int) {
        // No VI layer crop: the whole frame.
        if !crop.is_null() {
            for i in 0..4 {
                unsafe {
                    *crop.add(i) = 0;
                }
            }
        }
    }

    // ---- What the NVN front end (crates/rt-nvn/src/host) asks a game's host, and there is no game ----
    /// A function that answers with one value, and one that does nothing.
    macro_rules! answers {
        ($($name:ident($($p:ident: $t:ty),*) -> $r:ty = $value:expr;)*) => {$(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name($(_: $t),*) -> $r {
                $value
            }
        )*};
    }
    answers! {
        dm_sdk_major() -> c_int = 0;
        dm_sdk_ounce() -> c_int = 0;
        dm_sdk_nvn2_item(item: c_uint, out: *mut c_int) -> c_int = 0;
        dm_glslc_gpu_code(major: *mut c_int, minor: *mut c_int) -> c_int = 0;
        dm_codec_is_video_mem(mem: *const c_void, size: u64, stride: *mut u32) -> c_int = 0;
        dm_native_image(handle: u32, mem: *mut *mut u8, size: *mut u64, w: *mut u32, h: *mut u32, stride: *mut u32) -> c_int = 0;
        dm_chat_camera_image(handle: u32, mem: *mut *mut u8, size: *mut u64, w: *mut u32, h: *mut u32, stride: *mut u32) -> c_int = 0;
        dm_guest_wait_take(all: *mut u64, longest: *mut u64, slept: *mut u64, native: *mut u64, what: *mut c_char, n: usize) -> c_int = 0;
        dm_movie_playing() -> c_int = 0;
        // Frames follow no limit of an engine.
        dm_fps_lock_engine() -> c_int = 1;
        dm_fps_lock_floor() -> c_int = 0;
        dm_fps_limit_step() -> c_int = 0;
        dm_fps_target_gen() -> c_int = 0;
        dm_fps_hold60() -> c_int = 0;
        nxhost_fps_limit_get() -> c_int = 0;
        dm_fps_lock_tick() -> () = ();
        dm_fps_step_fold() -> () = ();
        dm_host_work_add(n: c_int) -> () = ();
        dm_keys_stop() -> () = ();
        dm_thread_native_wait(entering: c_int) -> () = ();
        // No game's threads to stop, and no main module.
        dm_guest_stop_all(ns: u64) -> c_int = 0;
        dm_guest_resume_all() -> () = ();
        nxhost_fps_limit_set(fps: c_int) -> () = ();
        dm_main_build_id() -> *const c_char = c"".as_ptr();
    }

    /// The player's cap is `DM_FPS_TARGET`'s. Only the front end asks, which is linked with the replay.
    #[cfg(feature = "native-replay")]
    #[unsafe(no_mangle)]
    pub extern "C" fn dm_fps_target() -> c_int {
        rt_config::nvn::frame_rate_target()
    }

    /// No frame step.
    #[unsafe(no_mangle)]
    pub static mut dm_fps_state: *mut u8 = ptr::null_mut();

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_fs_time(open: *mut u64, read: *mut u64, bytes: *mut u64) {
        // No game files.
        for out in [open, read, bytes] {
            if !out.is_null() {
                unsafe { *out = 0 };
            }
        }
    }

    // ---- The game's modules, and the entries of nvn_entry.S ----
    #[unsafe(no_mangle)]
    pub static mut g_mod: *mut c_void = ptr::null_mut();

    #[unsafe(no_mangle)]
    pub static mut g_nmod: c_int = 0;

    #[unsafe(no_mangle)]
    pub extern "C" fn nvn_unimpl_entry() {
        note("nvn_unimpl_entry");
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn nvn_prof_entry() {
        note("nvn_prof_entry");
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn nvn_big_entry() {
        note("nvn_big_entry");
    }

    // ---- Other platform/host symbols ----
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn AHardwareBuffer_allocate(
        _desc: *const c_void,
        _out: *mut *mut c_void,
    ) -> c_int {
        note("AHardwareBuffer_allocate");
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn AHardwareBuffer_release(_buffer: *mut c_void) {
        note("AHardwareBuffer_release");
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn AHardwareBuffer_sendHandleToUnixSocket(
        _buffer: *mut c_void,
        _socket_fd: c_int,
    ) -> c_int {
        note("AHardwareBuffer_sendHandleToUnixSocket");
        -1
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    mod fault_dispatch {
        use super::{FAULT_HOOKS, MAX_FAULT_HOOKS, N_FAULT_HOOKS, c_int, c_void};
        use core::sync::atomic::Ordering;

        #[repr(C)]
        struct SigSet([u64; 16]);
        #[repr(C)]
        struct SigAction {
            handler: usize,
            mask: SigSet,
            flags: c_int,
            restorer: usize,
        }
        unsafe extern "C" {
            fn sigaction(sig: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
            fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
            fn _exit(code: c_int) -> !;
        }
        const SIGBUS: c_int = 7;
        const SIGSEGV: c_int = 11;
        const SA_SIGINFO: c_int = 4;

        unsafe extern "C" fn on_fault(sig: c_int, info: *mut c_void, uc: *mut c_void) {
            // Linux x86_64 siginfo_t: si_addr is at byte 16.
            let addr = unsafe { *((info as *const u8).add(16) as *const *mut c_void) };
            let is_write = if sig == SIGSEGV {
                // glibc x86_64 ucontext_t: uc_mcontext.gregs at byte 40, REG_ERR index 19.
                let gregs = unsafe { (uc as *const u8).add(40) as *const i64 };
                unsafe { (*gregs.add(19) & 2) != 0 } // X86_PF_WRITE
            } else {
                false
            };
            let n = N_FAULT_HOOKS.load(Ordering::Acquire).min(MAX_FAULT_HOOKS);
            for hook in FAULT_HOOKS.iter().take(n) {
                let f = hook.load(Ordering::Acquire);
                if f != 0 {
                    let f: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int =
                        unsafe { core::mem::transmute(f) };
                    if unsafe { f(addr, is_write as c_int, uc) } != 0 {
                        return;
                    }
                }
            }
            // No hook claimed it: only async-signal-safe calls from here.
            let msg =
                b"desktop-host: unhandled SIGSEGV or SIGBUS (no page-fault hook claimed it)\n";
            unsafe {
                write(2, msg.as_ptr().cast(), msg.len());
                _exit(128 + sig)
            }
        }

        #[allow(clippy::fn_to_numeric_cast, function_casts_as_integer)]
        pub(super) unsafe fn install() {
            let sa = SigAction {
                handler: on_fault as *const () as usize,
                mask: SigSet([0; 16]),
                flags: SA_SIGINFO,
                restorer: 0,
            };
            unsafe {
                if sigaction(SIGSEGV, &sa, core::ptr::null_mut()) != 0 {
                    eprintln!("desktop-host: cannot install the SIGSEGV handler");
                }
                if sigaction(SIGBUS, &sa, core::ptr::null_mut()) != 0 {
                    eprintln!("desktop-host: cannot install the SIGBUS handler");
                }
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn crash_install() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        unsafe {
            fault_dispatch::install();
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        note("crash_install");
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn crash_set_wait_dump(_hook: Option<unsafe extern "C" fn()>) {
        // No crash report in desktop-host: the registration is accepted and ignored.
    }

    // engine/host/crash.c owns this registration; desktop-host's signal handler (crash_install
    // above) does not report a compile note.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn crash_set_compile_note(
        _note: Option<unsafe extern "C" fn(c_int, u64, u64)>,
    ) {
        // As crash_set_wait_dump: no crash report to send the note to.
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn front_screen_max_fps() -> c_int {
        note("front_screen_max_fps");
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn module_of(_p: *const c_void) -> *mut c_void {
        // No guest module table in desktop-host: call sites print ?+host-address.
        ptr::null_mut()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn svc_guest_range(base: *mut *mut u8, size: *mut usize) {
        note("svc_guest_range");
        if !base.is_null() {
            unsafe {
                *base = ptr::null_mut();
            }
        }
        if !size.is_null() {
            unsafe {
                *size = 0;
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn vka_gl_ahb(_serial: u64) -> *mut c_void {
        note("vka_gl_ahb");
        ptr::null_mut()
    }

    // ---- zlib (valid stored/deflate stream via miniz_oxide, no system libz) ----
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn crc32(crc: c_ulong, buf: *const u8, len: c_uint) -> c_ulong {
        let mut c = (crc as u32) ^ 0xffff_ffff;
        if !buf.is_null() {
            let bytes = unsafe { slice::from_raw_parts(buf, len as usize) };
            for &b in bytes {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        (c >> 1) ^ 0xedb8_8320
                    } else {
                        c >> 1
                    };
                }
            }
        }
        (c ^ 0xffff_ffff) as c_ulong
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn compressBound(source_len: c_ulong) -> c_ulong {
        source_len
            .wrapping_add(source_len >> 12)
            .wrapping_add(source_len >> 14)
            .wrapping_add(source_len >> 25)
            .wrapping_add(13)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn compress2(
        dest: *mut u8,
        dest_len: *mut c_ulong,
        source: *const u8,
        source_len: c_ulong,
        level: c_int,
    ) -> c_int {
        if dest.is_null() || dest_len.is_null() || (source.is_null() && source_len > 0) {
            return -2;
        }
        let src = if source_len == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(source, source_len as usize) }
        };
        let level = if level < 0 {
            6
        } else if level > 9 {
            9
        } else {
            level
        } as u8;
        let mut compressed = miniz_oxide::deflate::compress_to_vec_zlib(src, level);
        let cap = unsafe { *dest_len } as usize;
        if compressed.len() > cap && level != 0 {
            compressed = miniz_oxide::deflate::compress_to_vec_zlib(src, 0);
        }
        if compressed.len() > cap {
            return -5;
        }
        unsafe {
            ptr::copy_nonoverlapping(compressed.as_ptr(), dest, compressed.len());
            *dest_len = compressed.len() as c_ulong;
        }
        0
    }

    // build.rs compiles the replay's C units with -Ddlopen=dm_desktop_dlopen, so this is
    // the only dlopen the C sees and the executable does not export libc's dlopen to the
    // whole process (libLLVM, libxml2, ICU keep their own bindings). The replay opens the
    // loader as "libvulkan.so"; systems with only the runtime package ship the versioned
    // soname, so map that one name to libvulkan.so.1 and pass every other call through.
    #[cfg(all(feature = "native-replay", target_os = "linux"))]
    const VULKAN_LOADER_ALTERNATIVES: &[&std::ffi::CStr] = &[c"libvulkan.so.1"];
    // macOS: the Vulkan loader (Homebrew vulkan-loader, or the LunarG SDK) by its own name, then
    // by Homebrew's prefixes, which dlopen does not search
    #[cfg(all(feature = "native-replay", target_os = "macos"))]
    const VULKAN_LOADER_ALTERNATIVES: &[&std::ffi::CStr] = &[
        c"libvulkan.1.dylib",
        c"/opt/homebrew/lib/libvulkan.1.dylib",
        c"/usr/local/lib/libvulkan.1.dylib",
    ];

    #[cfg(feature = "native-replay")]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn dm_desktop_dlopen(
        filename: *const c_char,
        flags: c_int,
    ) -> *mut c_void {
        let h = unsafe { dlopen(filename, flags) };
        if !h.is_null() || filename.is_null() {
            return h;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(filename) };
        if name.to_bytes() == b"libvulkan.so" {
            for alt in VULKAN_LOADER_ALTERNATIVES {
                let h1 = unsafe { dlopen(alt.as_ptr(), flags) };
                if !h1.is_null() {
                    static LOGGED: Once = Once::new();
                    LOGGED.call_once(|| {
                        eprintln!(
                            "[dm] desktop-host: loaded {} for libvulkan.so",
                            alt.to_string_lossy()
                        );
                    });
                    return h1;
                }
            }
        }
        h
    }

    #[cfg(feature = "native-replay")]
    pub fn preflight_vulkan() -> Result<(), String> {
        let so = c"libvulkan.so";
        let h = unsafe { dm_desktop_dlopen(so.as_ptr(), 2) };
        if h.is_null() {
            return Err(format!(
                "no Vulkan loader: cannot open libvulkan.so or {:?}",
                VULKAN_LOADER_ALTERNATIVES
            ));
        }
        unsafe {
            dlclose(h);
        }
        Ok(())
    }

    #[cfg(not(feature = "native-replay"))]
    pub fn preflight_vulkan() -> Result<(), String> {
        Err(
            "native C replay is not built; rebuild with --features native-replay \
             (testlab.py run --level 2 enables it)"
                .to_string(),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sha256_known_vector() {
            let mut out = [0u8; 32];
            unsafe {
                plat_sha256(b"abc".as_ptr() as *const c_void, 3, out.as_mut_ptr());
            }
            let want = [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ];
            assert_eq!(out, want);
        }

        #[test]
        fn crc32_and_zlib_compress() {
            let crc = unsafe { crc32(0, b"123456789".as_ptr(), 9) };
            assert_eq!(crc, 0xcbf4_3926);
            let src = b"peanuts desktop zlib round trip";
            let mut dest = vec![0u8; compressBound(src.len() as c_ulong) as usize];
            let mut dest_len = dest.len() as c_ulong;
            let rc = unsafe {
                compress2(
                    dest.as_mut_ptr(),
                    &mut dest_len,
                    src.as_ptr(),
                    src.len() as c_ulong,
                    6,
                )
            };
            assert_eq!(rc, 0);
            dest.truncate(dest_len as usize);
            let back = miniz_oxide::inflate::decompress_to_vec_zlib(&dest).expect("zlib stream");
            assert_eq!(back, src);
        }

        #[test]
        fn zlib_incompressible_at_level_one() {
            let mut src = vec![0u8; 1 << 16];
            let mut x: u32 = 7;
            for b in &mut src {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                *b = x as u8;
            }
            let mut dest = vec![0u8; compressBound(src.len() as c_ulong) as usize];
            let mut dest_len = dest.len() as c_ulong;
            let rc = unsafe {
                compress2(
                    dest.as_mut_ptr(),
                    &mut dest_len,
                    src.as_ptr(),
                    src.len() as c_ulong,
                    1,
                )
            };
            assert_eq!(rc, 0);
            dest.truncate(dest_len as usize);
            let back = miniz_oxide::inflate::decompress_to_vec_zlib(&dest).expect("zlib stream");
            assert_eq!(back, src);
        }
    }
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub use platform::{init_runtime, keep_rt_symbols, preflight_vulkan};

#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
)))]
pub fn init_runtime() {}

#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
)))]
pub fn keep_rt_symbols() {}

#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
)))]
pub fn preflight_vulkan() -> Result<(), String> {
    Err("desktop-host is only supported on x86_64 or aarch64 Linux or arm64 macOS".to_string())
}

#[cfg(all(
    test,
    not(any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ),
        all(target_os = "macos", target_arch = "aarch64")
    ))
))]
mod non_native_tests {
    #[test]
    fn stub_reports_unsupported_target() {
        assert!(super::preflight_vulkan().is_err());
    }
}
