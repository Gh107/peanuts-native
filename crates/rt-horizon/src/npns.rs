// SPDX-License-Identifier: GPL-3.0-only
//! Nextendo Network has no push server. Accept listeners, never signal their events,
//! and end the client's receive loop with the specific "nothing to receive" result.

use std::ffi::{CStr, c_char};

const SERVICE: &CStr = c"npns:u";

unsafe fn is_npns(name: *const c_char) -> bool {
    // SAFETY: the service name is terminated or fills the eight-byte HIPC field.
    !name.is_null() && unsafe { libc::strncmp(name, SERVICE.as_ptr(), 8) == 0 }
}

fn reply(cmd: u32, copy: &mut u32, event: impl FnOnce() -> u32) -> u32 {
    match cmd {
        3 | 4 => return 0x69a,    // Receive, ReceiveRaw
        5 | 7 => *copy = event(), // GetReceiveEvent, GetStateChangeEvent
        _ => {}                   // Listen, close, and all other requests succeed.
    }
    0
}

#[cfg(target_os = "android")]
pub(super) const CONNECT: &CStr = c"_ZN2nn2sf4hipc20ConnectToHipcServiceEPNS_3svc6HandleEPKc";

#[cfg(target_os = "android")]
pub(super) unsafe extern "C" fn connect(out: *mut u32, name: *const c_char) -> u32 {
    use crate::sf::{PnSfRequest, PnSfServe};
    use std::ptr;

    type Connect = unsafe extern "C" fn(*mut u32, *const c_char) -> u32;
    unsafe extern "C" {
        fn dprintf(fd: i32, fmt: *const c_char, ...) -> i32;
        fn pn_upstream(symbol: *const c_char) -> Option<Connect>;
        fn sf_new_session(name: *const c_char, serve: PnSfServe) -> u32;
        fn hle_new_event(write_end: *mut u32) -> u32;
    }

    unsafe extern "C" fn serve(request: *mut PnSfRequest) -> u32 {
        // SAFETY: host_os/sf.rs supplies a live request and accepts a null write end for an unsignaled event.
        let r = unsafe { &mut *request };
        reply(r.cmd, &mut r.copy, || unsafe {
            hle_new_event(ptr::null_mut())
        })
    }

    // SAFETY: the SDK supplies the service name and writable handle. The matching
    // swforce entry in host_os/sf.rs has this same Connect ABI.
    unsafe {
        if !is_npns(name) {
            return match pn_upstream(CONNECT.as_ptr()) {
                Some(upstream) => upstream(out, name),
                None => {
                    dprintf(
                        2,
                        c"[dm] [RED] online: missing ConnectToHipcService in swforce\n".as_ptr(),
                    );
                    0xe15 // sm ResultNotRegistered
                }
            };
        }
        let handle = sf_new_session(SERVICE.as_ptr(), serve);
        *out = handle;
        dprintf(
            2,
            c"[dm] online: npns:u → host session %#x (push notifications that never arrive)\n"
                .as_ptr(),
            handle,
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_service_matches() {
        unsafe {
            assert!(is_npns(SERVICE.as_ptr()));
            assert!(!is_npns(c"npns:s".as_ptr()));
            assert!(!is_npns(b"npns:uxx".as_ptr().cast()));
            assert!(!is_npns(std::ptr::null()));
        }
    }

    #[test]
    fn only_event_requests_create_handles() {
        for cmd in (0..=10).chain([crate::sf::PN_SF_CLOSE]) {
            let mut copy = 0;
            let result = reply(cmd, &mut copy, || 42);
            assert_eq!(result, if matches!(cmd, 3 | 4) { 0x69a } else { 0 });
            assert_eq!(copy, if matches!(cmd, 5 | 7) { 42 } else { 0 });
        }
    }
}
