// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// contain: a driver that really crashes, below a handler that asks the hook as crash.c does. On arm64 it is the jump the
// phones take, on x86-64 its twin.
#![cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use rt_pso::compile_guard::{place, set_driver};
use rt_pso::contain::{self, Crash, Create, call, count, pn_compile_fault};
use std::ffi::{c_int, c_void};
use std::hint::black_box;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, Once};

// A driver that takes a frame of 4 KiB, puts something else into every register it must give back, and reads 0x18.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".text",
    ".globl t_driver, t_driver_at, t_driver_end",
    "t_driver:",
    "sub rsp, 4104",
    "mov rbx, -1",
    "mov rbp, rbx",
    "mov r12, rbx",
    "mov r13, rbx",
    "mov r14, rbx",
    "mov r15, rbx",
    "mov eax, 0x18",
    "t_driver_at:",
    "mov rax, [rax]",
    "ud2",
    "t_driver_end:",
);
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".text",
    ".p2align 2",
    ".globl t_driver, t_driver_at, t_driver_end",
    "t_driver:",
    "sub sp, sp, #4096",
    "mov x19, #-1",
    "mov x20, x19",
    "mov x21, x19",
    "mov x22, x19",
    "mov x23, x19",
    "mov x24, x19",
    "mov x25, x19",
    "mov x26, x19",
    "mov x27, x19",
    "mov x28, x19",
    "mov x29, x19",
    "mov x30, x19",
    "fmov d8, x19",
    "fmov d9, x19",
    "fmov d10, x19",
    "fmov d11, x19",
    "fmov d12, x19",
    "fmov d13, x19",
    "fmov d14, x19",
    "fmov d15, x19",
    "mov x9, #0x18",
    "t_driver_at:",
    "ldr x9, [x9]",
    "brk #0",
    "t_driver_end:",
);

unsafe extern "C" {
    fn t_driver(
        dev: *mut c_void,
        cache: u64,
        n: u32,
        info: *const c_void,
        alloc: *const c_void,
        out: *mut u64,
    ) -> c_int;
    fn t_driver_at();
    fn t_driver_end();
}

/// The fault signal as crash.c has it: the hook, else the default way.
unsafe extern "C" fn on_fault(sig: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // SAFETY: the signal's own.
    unsafe {
        if pn_compile_fault((*info).si_addr(), 0, context) == 0 {
            libc::signal(sig, libc::SIG_DFL);
        }
    }
}

fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    static HANDLER: Once = Once::new();
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    HANDLER.call_once(|| {
        // SAFETY: a handler of this type, as crash_install sets it.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_fault as *const () as usize;
            sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            assert_eq!(libc::sigaction(libc::SIGSEGV, &sa, null_mut()), 0);
        }
    });
    let of = |f: unsafe extern "C" fn()| f as *const () as u64;
    set_driver(&[(t_driver as Create as *const () as u64, of(t_driver_end))]);
    contain::set(true);
    one
}

fn crash() -> (c_int, Option<Crash>, [u64; 2]) {
    let mut out = [7, 8];
    // SAFETY: two handles; the driver reads nothing of the rest.
    let (r, crash) = unsafe {
        call(
            t_driver,
            null_mut(),
            1,
            2,
            null_mut(),
            null_mut(),
            out.as_mut_ptr(),
        )
    };
    (r, crash, out)
}

#[test]
fn a_crash_ends_the_call_and_nothing_else() {
    let _one = alone();
    let before = count();
    let at = t_driver_at as *const () as u64;
    // values that live in the registers the driver spoiled
    let (mut whole, mut real) = (black_box(3u64), black_box(0.5f64));
    for i in 0..1000u64 {
        let got = crash();
        assert_eq!(got, (-13, Some(Crash { pc: at, at: 0x18 }), [0, 0]), "{i}");
        whole = whole.wrapping_mul(31).wrapping_add(i);
        real = real * 0.75 + i as f64;
    }
    let (mut same, mut near) = (3u64, 0.5f64);
    for i in 0..1000u64 {
        same = same.wrapping_mul(31).wrapping_add(i);
        near = near * 0.75 + i as f64;
    }
    assert_eq!((whole, real.to_bits()), (same, near.to_bits()));
    assert_eq!(count(), before + 1000);
    assert!(place(at).starts_with("the driver+0x"), "{}", place(at));
    // the signal is let through again, and a panic still unwinds through the caller
    let caught = std::panic::catch_unwind(|| {
        crash();
        panic!("the caller's own");
    });
    assert!(caught.is_err());
}

#[test]
fn threads_crash_beside_each_other() {
    let _one = alone();
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| (0..500).for_each(|_| assert_eq!(crash().0, -13)));
        }
    });
}

#[test]
fn a_call_that_ends_well_is_as_without() {
    unsafe extern "C" fn driver(
        dev: *mut c_void,
        cache: u64,
        n: u32,
        info: *const c_void,
        alloc: *const c_void,
        out: *mut u64,
    ) -> c_int {
        // SAFETY: the test's handles.
        unsafe { out.write(dev.addr() as u64 + cache + info.addr() as u64 + alloc.addr() as u64) };
        n as c_int
    }
    let _one = alone();
    let at = |a: usize| std::ptr::without_provenance_mut::<c_void>(a);
    for on in [true, false] {
        contain::set(on);
        let mut out = 0;
        // SAFETY: as the driver above reads them.
        let r = unsafe { call(driver, at(1), 20, 5, at(300), at(4000), &mut out) };
        assert_eq!((r, out), ((5, None), 4321));
    }
}

/// A signal's context with this pc.
fn context(pc: u64) -> Box<libc::ucontext_t> {
    // SAFETY: numbers and null pointers.
    let mut c: Box<libc::ucontext_t> = Box::new(unsafe { std::mem::zeroed() });
    #[cfg(target_arch = "x86_64")]
    {
        c.uc_mcontext.gregs[libc::REG_RIP as usize] = pc as i64;
    }
    #[cfg(target_arch = "aarch64")]
    {
        c.uc_mcontext.pc = pc;
    }
    c
}

fn asked(c: &mut libc::ucontext_t) -> c_int {
    // SAFETY: a context of the type.
    unsafe { pn_compile_fault(null_mut(), 0, std::ptr::from_mut(c).cast()) }
}

#[test]
fn whose_fault_it_is() {
    static STEP: AtomicU32 = AtomicU32::new(0);
    /// A driver that has the hook asked from inside, as the signal would.
    unsafe extern "C" fn driver(
        _: *mut c_void,
        _: u64,
        _: u32,
        _: *const c_void,
        _: *const c_void,
        _: *mut u64,
    ) -> c_int {
        let theirs = t_driver_at as *const () as u64;
        assert_eq!(asked(&mut context(0x1000)), 0, "the game's code");
        let other = std::thread::spawn(move || asked(&mut context(theirs)));
        assert_eq!(other.join().unwrap(), 0, "a thread of the driver's own");
        contain::set(false);
        assert_eq!(asked(&mut context(theirs)), 0, "switched off");
        contain::set(true);
        assert_eq!(asked(&mut context(theirs)), 1);
        assert_eq!(asked(&mut context(theirs)), 0, "once a call");
        STEP.fetch_add(1, SeqCst);
        0
    }
    let _one = alone();
    let theirs = t_driver_at as *const () as u64;
    assert_eq!(asked(&mut context(theirs)), 0, "outside a call");
    // SAFETY: nothing is read; no handle.
    let got = unsafe { call(driver, null_mut(), 0, 0, null_mut(), null_mut(), null_mut()) };
    let crash = Crash { pc: theirs, at: 0 };
    assert_eq!((got, STEP.load(SeqCst)), ((0, Some(crash)), 1));
    assert_eq!(asked(&mut context(theirs)), 0, "after it");
    // SAFETY: null is allowed.
    assert_eq!(unsafe { pn_compile_fault(null_mut(), 0, null_mut()) }, 0);
}
