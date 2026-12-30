// SPDX-License-Identifier: GPL-3.0-only
//! entry.S has 1024 stubs, each loading one page-relative gate stack top.

use super::{OnceLock, c_void, fatal, key, null_mut, plat_slots_own};
use core::ffi::c_int;
use std::sync::Mutex;

const COUNT: usize = 1024;
const GUARD: usize = 16384;
const SIZE: usize = 1 << 20;

unsafe extern "C" {
    static mut dm_gate_top: [usize; COUNT];
    static dm_gate_stubs: [u8; COUNT * 16];
}

// A thread retains its slot until pthread_exit, including repeated setup.
static FREE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static SLOT: OnceLock<libc::pthread_key_t> = OnceLock::new();

extern "C" fn release(p: *mut c_void) {
    FREE.lock().unwrap().push(p as usize - 1);
}

fn slot() -> usize {
    let k = *SLOT.get_or_init(|| {
        if (&raw const dm_gate_top).addr() & 0xfff != 0 {
            fatal("gate stack table is not page-aligned");
        }
        *FREE.lock().unwrap() = (0..COUNT).rev().collect();
        key(release)
    });
    // SAFETY: a permanent pthread key stores index + 1, never a dereferenced pointer.
    unsafe {
        let previous = libc::pthread_getspecific(k) as usize;
        if previous != 0 {
            return previous - 1;
        }
        let index = FREE
            .lock()
            .unwrap()
            .pop()
            .unwrap_or_else(|| fatal("more than 1024 threads with a gate stack"));
        if libc::pthread_setspecific(k, (index + 1) as *mut c_void) != 0 {
            fatal("cannot save gate slot");
        }
        index
    }
}

#[unsafe(no_mangle)]
extern "C" fn dm_gate_nested(sp: u64) -> ! {
    rt_config::log::log(format_args!(
        "FATAL SVC gate entered on its own gate stack (sp {sp:#x}): a gate handler ran guest code"
    ));
    std::process::abort()
}

#[inline(never)]
#[unsafe(no_mangle)]
extern "C" fn guest_gate_stack(own_stack: c_int) {
    let index = slot();
    // SAFETY: thread_main switches to the guest stack after this call. Below
    // this frame the pthread stack is then free for SVCs. The main thread
    // stays on its pthread stack and needs a separate process-lifetime mapping.
    unsafe {
        let top: usize;
        if own_stack != 0 {
            #[cfg(target_arch = "x86_64")]
            core::arch::asm!("mov {}, rsp", out(reg) top, options(nomem, nostack, preserves_flags));
            #[cfg(target_arch = "aarch64")]
            core::arch::asm!("mov {}, sp", out(reg) top, options(nomem, nostack, preserves_flags));
        } else {
            let base = libc::mmap(
                null_mut(),
                SIZE + GUARD,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            if base == libc::MAP_FAILED || libc::mprotect(base, GUARD, libc::PROT_NONE) != 0 {
                fatal("cannot map a gate stack");
            }
            top = base.addr() + GUARD + SIZE;
        }
        // Only this thread can publish to this entry until its key destructor runs.
        dm_gate_top[index] = top & !15;
        (*plat_slots_own()).gate = (&raw const dm_gate_stubs).cast::<u8>().add(16 * index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_slots::{Slots, guest_thread_init, guest_thread_set_id};
    use std::cell::UnsafeCell;

    #[repr(align(4096))]
    struct Tops([usize; COUNT]);

    #[unsafe(export_name = "dm_gate_top")]
    static mut TOPS: Tops = Tops([0; COUNT]);
    #[unsafe(export_name = "dm_gate_stubs")]
    static STUBS: [u8; COUNT * 16] = [0; COUNT * 16];

    #[unsafe(export_name = "plat_slots_own")]
    extern "C" fn slots() -> *mut Slots {
        thread_local! {
            static S: UnsafeCell<Slots> = const { UnsafeCell::new(Slots {
                x18: null_mut(), tls: null_mut(), tlr: null_mut(), gate: core::ptr::null(),
            }) };
        }
        S.with(UnsafeCell::get)
    }

    #[test]
    fn gate_and_tls_survive_reinitialization() {
        let run = || {
            guest_thread_init();
            guest_gate_stack(1);
            let k = slot();
            // SAFETY: this thread alone owns this slot and the blocks init installed.
            unsafe {
                let s = slots();
                assert_eq!((*s).gate, STUBS.as_ptr().add(16 * k));
                assert_ne!(TOPS.0[k], 0);
                assert_eq!(TOPS.0[k] % 16, 0);
                (*s).tls = core::ptr::dangling_mut::<u8>().cast();
                (*s).tlr = core::ptr::dangling_mut();
                guest_thread_init();
                guest_thread_set_id(0x1_0000_0049);
                let tlr = (*s).tlr;
                assert_eq!(tlr.add(0x110).cast::<u32>().read(), 73);
                assert_eq!(tlr.add(0x1f8).cast::<*mut u8>().read(), tlr.add(0x200));
                assert_eq!((*s).gate, STUBS.as_ptr().add(16 * k));
            }
            guest_gate_stack(1);
            assert_eq!(slot(), k);
            k
        };
        let first = std::thread::spawn(run).join().unwrap();
        assert_eq!(std::thread::spawn(run).join().unwrap(), first);
    }

    #[test]
    fn nested_gate_aborts() {
        use std::os::unix::process::CommandExt;
        const CHILD: &str = "nested-gate-child";
        if std::env::args_os().next().as_deref() == Some(std::ffi::OsStr::new(CHILD)) {
            dm_gate_nested(0x1234);
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("thread_slots::gate::tests::nested_gate_aborts")
            .arg0(CHILD)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("own gate stack (sp 0x1234)"));
    }
}
