#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use desktop_host as _;
use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

unsafe extern "C" {
    fn crash_install();
    fn dm_fault_explain_register(hook: Option<unsafe extern "C" fn(*mut c_void)>);
    fn dm_fault_hook_register(
        hook: Option<unsafe extern "C" fn(*mut c_void, i32, *mut c_void) -> i32>,
    );
    fn dm_guest_write_prep_register(hook: Option<unsafe extern "C" fn(*mut c_void, usize)>);
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_PRIVATE: i32 = 2;
const MAP_ANONYMOUS: i32 = 0x20;
const PAGE: usize = 4096;

static PREP_CALLS: Mutex<Vec<(u8, usize, usize)>> = Mutex::new(Vec::new());

unsafe extern "C" fn prep_first(addr: *mut c_void, len: usize) {
    PREP_CALLS.lock().unwrap().push((1, addr as usize, len));
}

unsafe extern "C" fn prep_second(addr: *mut c_void, len: usize) {
    PREP_CALLS.lock().unwrap().push((2, addr as usize, len));
}

#[test]
fn host_write_prepare_calls_hooks_in_registration_order() {
    unsafe {
        dm_guest_write_prep_register(Some(prep_first));
        dm_guest_write_prep_register(Some(prep_second));
        dm_guest_write_prep_register(None);
        dm_guest_write_prepare(0x12340 as *mut c_void, 0x1800);
    }
    assert_eq!(
        *PREP_CALLS.lock().unwrap(),
        vec![(1, 0x12340, 0x1800), (2, 0x12340, 0x1800)]
    );
}

static FAULT_CLAIMED: AtomicBool = AtomicBool::new(false);
static FAULT_ADDR: AtomicUsize = AtomicUsize::new(0);
static FAULT_PAGE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn unprotect_faulted_page(
    addr: *mut c_void,
    is_write: i32,
    uc: *mut c_void,
) -> i32 {
    if !uc.is_null() && is_write == 1 {
        let page = (addr as usize) & !(PAGE - 1);
        if page == FAULT_PAGE.load(Ordering::SeqCst) {
            let ok = unsafe { mprotect(page as *mut c_void, PAGE, PROT_READ | PROT_WRITE) } == 0;
            if ok {
                FAULT_ADDR.store(addr as usize, Ordering::SeqCst);
                FAULT_CLAIMED.store(true, Ordering::SeqCst);
                return 1;
            }
        }
    }
    0
}

#[test]
fn crash_install_dispatches_a_write_fault_hook_and_retries_the_instruction() {
    let mem = unsafe {
        mmap(
            ptr::null_mut(),
            PAGE,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(mem as isize, -1, "mmap failed");
    FAULT_PAGE.store(mem as usize, Ordering::SeqCst);
    let byte = mem as *mut u8;
    unsafe {
        byte.write_volatile(0x11);
        assert_eq!(mprotect(mem, PAGE, PROT_READ), 0);
        dm_fault_explain_register(Some(explain_unused));
        crash_install();
        dm_fault_hook_register(Some(unprotect_faulted_page));
        byte.write_volatile(0x5a);
        assert_eq!(byte.read_volatile(), 0x5a);
        assert!(FAULT_CLAIMED.load(Ordering::SeqCst));
        assert_eq!(
            FAULT_ADDR.load(Ordering::SeqCst),
            FAULT_PAGE.load(Ordering::SeqCst)
        );
        assert_eq!(munmap(mem, PAGE), 0);
    }
}

unsafe extern "C" fn explain_unused(_addr: *mut c_void) {}
