// SPDX-License-Identifier: GPL-3.0-only
//! Offline nn::friends. SDK object accessors stay in the guest. Only calls
//! which reach the unavailable service are intercepted.
use crate::friends::{FAIL, pn_hz_friend_add, pn_hz_friend_key};
use std::ffi::c_void;
type Ptr = *mut c_void;

#[cfg(target_os = "android")]
unsafe extern "C" {
    fn dm_account_start_uid(out: *mut u8) -> i32;
    fn dm_coop_node() -> Ptr;
    fn coop_env_uid(out: *mut u8) -> i32;
    fn hle_bind_system_event(ev: Ptr, autoclear: i32);
    fn hle_signal_system_event(ev: Ptr);
}

// Hosts without the optional co-op module or account service have no node or user.
#[cfg(target_os = "android")]
core::arch::global_asm!(
    ".text",
    ".p2align 2",
    ".weak dm_coop_node",
    "dm_coop_node:",
    "mov x0, xzr",
    "ret",
    ".weak coop_env_uid",
    "coop_env_uid:",
    "mov w0, wzr",
    "ret",
    ".weak dm_account_start_uid",
    "dm_account_start_uid:",
    "mov w0, wzr",
    "ret"
);

#[repr(C, align(16))]
struct Event([u8; 256]);
static mut NOTIFY: Event = Event([0; 256]);
static mut INVITE: Event = Event([0; 256]);

fn quiet_event(ev: Ptr) -> Ptr {
    unsafe {
        hle_bind_system_event(ev, 0);
    }
    ev
}
extern "C" fn notification(_: Ptr) -> Ptr {
    quiet_event((&raw mut NOTIFY).cast())
}
extern "C" fn invitation() -> Ptr {
    quiet_event((&raw mut INVITE).cast())
}
extern "C" fn complete(_: Ptr, ev: Ptr) -> u32 {
    unsafe {
        hle_signal_system_event(ev);
    }
    0
}

// Presence is accepted locally. No updates are sent to the network.
extern "C" fn presence_update(_: Ptr, _: Ptr) -> u32 {
    0
}
extern "C" fn presence_commit(_: Ptr) -> u32 {
    0
}

extern "C" fn add_history(_: Ptr, _: Ptr, _: Ptr) -> u32 {
    pn_hz_friend_add(!unsafe { dm_coop_node() }.is_null())
}
unsafe extern "C" fn history_key(out: *mut u8, uid: *const u8, local: i32) -> u32 {
    unsafe { pn_hz_friend_key(out, uid, local, coop_env_uid) }
}
unsafe extern "C" fn starting_key(out: *mut u8, local: i32) -> u32 {
    let mut uid = [0; 16];
    if unsafe { dm_account_start_uid(uid.as_mut_ptr()) } == 0 {
        return FAIL;
    }
    unsafe { history_key(out, uid.as_ptr(), local) }
}

// Only the account ID list with a Uid and the old blocked list without one succeed.
unsafe fn empty(count: *mut i32, result: u32) -> u32 {
    if !count.is_null() {
        unsafe {
            *count = 0;
        }
    }
    result
}
unsafe extern "C" fn list(n: *mut i32, _: Ptr, _: i32, _: i32, _: Ptr) -> u32 {
    unsafe { empty(n, FAIL) }
}
unsafe extern "C" fn ids(n: *mut i32, _: Ptr, _: Ptr, _: i32, _: i32, _: Ptr) -> u32 {
    unsafe { empty(n, 0) }
}
unsafe extern "C" fn blocked(n: *mut i32, _: Ptr, _: Ptr, _: i32, _: i32) -> u32 {
    unsafe { empty(n, FAIL) }
}
unsafe extern "C" fn blocked_old(n: *mut i32, _: Ptr, _: i32, _: i32) -> u32 {
    unsafe { empty(n, 0) }
}

extern "C" fn initialize() {}
extern "C" fn noop(_: Ptr) {}
extern "C" fn unavailable(_: Ptr) -> u32 {
    FAIL
}
extern "C" fn unavailable_pair(_: Ptr, _: Ptr) -> u32 {
    FAIL
}
extern "C" fn detail(_: Ptr, _: Ptr, _: Ptr, _: Ptr) -> u32 {
    FAIL
}
extern "C" fn profiles(_: Ptr, _: Ptr, _: Ptr, _: Ptr, _: i32) -> u32 {
    FAIL
}
extern "C" fn update(_: Ptr, _: Ptr, _: Ptr, _: i32) -> u32 {
    FAIL
}
extern "C" fn pop(_: Ptr, _: Ptr, _: Ptr, _: usize) -> i32 {
    0
}
extern "C" fn start(_: Ptr, _: i32, _: Ptr, _: Ptr, _: usize) -> u32 {
    FAIL
}
extern "C" fn send(_: Ptr, _: Ptr, _: i32, _: Ptr, _: Ptr, _: usize) -> u32 {
    FAIL
}
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_hle_friends_force: [super::ForceEntry; 36] = [
    super::ForceEntry {
        name: c"_ZN2nn7friends10InitializeEv".as_ptr(),
        function: initialize as *const c_void,
        why: c"connects to the friends service (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends12AsyncContextC1Ev".as_ptr(),
        function: noop as *const c_void,
        why: c"async context creates no session (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends12AsyncContextD1Ev".as_ptr(),
        function: noop as *const c_void,
        why: c"async context has no session to close (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends12AsyncContext14GetSystemEventEPNS_2os11SystemEventE".as_ptr(),
        function: complete as *const c_void,
        why: c"completion event fires immediately (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZNK2nn7friends12AsyncContext9GetResultEv".as_ptr(),
        function: unavailable as *const c_void,
        why: c"async result always fails (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends13GetFriendListEPiPNS0_6FriendEiiRKNS0_12FriendFilterE".as_ptr(),
        function: list as *const c_void,
        why: c"friend list is empty (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEiiRKNS0_12FriendFilterE".as_ptr(),
        function: ids as *const c_void,
        why: c"friend account ID list is empty (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdEiiRKNS0_12FriendFilterE".as_ptr(),
        function: list as *const c_void,
        why: c"friend account ID list is empty (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdEii".as_ptr(),
        function: blocked_old as *const c_void,
        why: c"blocked user list is empty (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends14GetProfileListEPNS0_12AsyncContextEPNS0_7ProfileERKNS_7account3UidEPKNS5_23NetworkServiceAccountIdEi".as_ptr(),
        function: profiles as *const c_void,
        why: c"profile query fails (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi".as_ptr(),
        function: update as *const c_void,
        why: c"friend info update fails (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends14AddPlayHistoryERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameES6_".as_ptr(),
        function: add_history as *const c_void,
        why: c"play history: registered nowhere; succeeds while a co-op node exists, else cut".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb".as_ptr(),
        function: history_key as *const c_void,
        why: c"play history key: a local one, as the console makes it with no network".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyEb".as_ptr(),
        function: starting_key as *const c_void,
        why: c"play history key for the starting user: a local one, as the console makes it with no network".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends17NotificationQueueC1Ev".as_ptr(),
        function: noop as *const c_void,
        why: c"notification queue creates no session (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends17NotificationQueueD1Ev".as_ptr(),
        function: noop as *const c_void,
        why: c"notification queue has no session to close (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends17NotificationQueue10InitializeERKNS_7account3UidE".as_ptr(),
        function: unavailable_pair as *const c_void,
        why: c"notification queue init fails (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends17NotificationQueue14GetSystemEventEv".as_ptr(),
        function: notification as *const c_void,
        why: c"notification event never fires (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends17NotificationQueue3PopEPNS0_16NotificationInfoE".as_ptr(),
        function: unavailable_pair as *const c_void,
        why: c"notification queue is always empty (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends36GetFriendInvitationNotificationEventEv".as_ptr(),
        function: invitation as *const c_void,
        why: c"invitation notification event never fires (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends38TryPopFriendInvitationNotificationInfoEPNS_7account3UidEPmPvm".as_ptr(),
        function: pop as *const c_void,
        why: c"no invitations (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends21StartFriendInvitationERKNS_7account3UidEiRKNS0_35FriendInvitationGameModeDescriptionEPKvm".as_ptr(),
        function: start as *const c_void,
        why: c"invitations unavailable (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends28StartSendingFriendInvitationERKNS_7account3UidEPKNS1_23NetworkServiceAccountIdEiRKNS0_35FriendInvitationGameModeDescriptionEPKvm".as_ptr(),
        function: send as *const c_void,
        why: c"invitations unavailable (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends18ShowUserDetailInfoERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_".as_ptr(),
        function: detail as *const c_void,
        why: c"friend detail applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends14ShowFriendListERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"friend list applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends19ShowBlockedUserListERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"blocked user list applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends29ShowReceivedFriendRequestListERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"received friend request applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends23StartFacedFriendRequestERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"in-person friend request applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends25StartSendingFriendRequestERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_".as_ptr(),
        function: detail as *const c_void,
        why: c"send friend request applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends33ShowMethodsOfSendingFriendRequestERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"send friend request applet (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEii".as_ptr(),
        function: blocked as *const c_void,
        why: c"blocked user list is empty (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"online play session unavailable (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE".as_ptr(),
        function: unavailable as *const c_void,
        why: c"online play session unavailable (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends12UserPresence10InitializeERKNS_7account3UidE".as_ptr(),
        function: presence_update as *const c_void,
        why: c"presence accepted, sent nowhere (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends12UserPresence14SetDescriptionEPKc".as_ptr(),
        function: presence_update as *const c_void,
        why: c"presence accepted, sent nowhere (cut)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn7friends12UserPresence6CommitEv".as_ptr(),
        function: presence_commit as *const c_void,
        why: c"presence accepted, sent nowhere (cut)".as_ptr(),
    },
];

#[cfg(not(target_os = "android"))]
use mocks::*;
#[cfg(not(target_os = "android"))]
mod mocks {
    use super::Ptr;
    thread_local! { pub static LOCAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    thread_local! { pub static HAS_USER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    pub unsafe fn dm_coop_node() -> Ptr {
        if LOCAL.get() {
            std::ptr::NonNull::<u8>::dangling().as_ptr().cast()
        } else {
            std::ptr::null_mut()
        }
    }
    pub unsafe fn dm_account_start_uid(out: *mut u8) -> i32 {
        if !HAS_USER.get() {
            return 0;
        }
        unsafe {
            out.write_bytes(1, 16);
        }
        1
    }
    pub unsafe extern "C" fn coop_env_uid(_: *mut u8) -> i32 {
        0
    }
    pub unsafe fn hle_bind_system_event(_: Ptr, auto: i32) {
        assert_eq!(auto, 0);
    }
    pub unsafe fn hle_signal_system_event(ev: Ptr) {
        unsafe {
            *ev.cast::<u8>() = 1;
        }
    }
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn offline_service() {
    let p = std::ptr::null_mut();
    initialize();
    noop(p);
    let mut signaled = 0u8;
    assert_eq!(complete(p, (&raw mut signaled).cast()), 0);
    assert_eq!(signaled, 1);
    assert_ne!(notification(p), invitation());
    assert_eq!(notification(p), notification(p));
    assert_eq!(notification(p) as usize % 16, 0);
    let mut n = 1;
    unsafe {
        assert_eq!(list(&mut n, p, 0, 1, p), FAIL);
        assert_eq!(n, 0);
        assert_eq!(list(std::ptr::null_mut(), p, 0, 1, p), FAIL);
        n = 1;
        assert_eq!(ids(&mut n, p, p, 0, 1, p), 0);
        assert_eq!(n, 0);
        n = 1;
        assert_eq!(blocked(&mut n, p, p, 0, 1), FAIL);
        assert_eq!(n, 0);
        n = 1;
        assert_eq!(blocked_old(&mut n, p, 0, 1), 0);
        assert_eq!(n, 0);
        let mut key = [255u8; 64];
        assert_eq!(starting_key(key.as_mut_ptr(), 0), FAIL);
        assert_eq!(history_key(key.as_mut_ptr(), [1; 16].as_ptr(), 1), 0);
        assert_eq!(&key[..5], &[1, 1, 0, 0, 1]);
        HAS_USER.set(true);
        let mut starting = [0; 64];
        assert_eq!(starting_key(starting.as_mut_ptr(), 1), 0);
        assert_eq!(starting, key);
    }
    assert_eq!(add_history(p, p, p), FAIL);
    LOCAL.set(true);
    let mut explicit = [0; 64];
    let mut starting = [0; 64];
    unsafe {
        assert_eq!(starting_key(starting.as_mut_ptr(), 1), 0);
        assert_eq!(history_key(explicit.as_mut_ptr(), [1; 16].as_ptr(), 1), 0);
    }
    assert_eq!(starting, explicit);
    assert_eq!(add_history(p, p, p), 0);
    LOCAL.set(false);
    HAS_USER.set(false);
    assert_eq!(presence_update(p, p), 0);
    assert_eq!(presence_commit(p), 0);
    assert_eq!(unavailable(p), FAIL);
    assert_eq!(unavailable_pair(p, p), FAIL);
    assert_eq!(detail(p, p, p, p), FAIL);
    assert_eq!(profiles(p, p, p, p, 0), FAIL);
    assert_eq!(update(p, p, p, 0), FAIL);
    assert_eq!(pop(p, p, p, 0), 0);
    assert_eq!(start(p, 0, p, p, 0), FAIL);
    assert_eq!(send(p, p, 0, p, p, 0), FAIL);
}
