// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_account.c.
//! nn::account: a console manages its users in the acc:u0 service, the host keeps the ones the front end gives it (`DM_USERS`, `DM_USER`).
//! Without `DM_USERS` there is one, the fixed first one named Player. Who they are, whose save is where and whom the selector offers is
//! [`crate::account`]'s; here are the SDK's entry points, the pictures' files and the log.
//!
//! The user selector asks the front end's picker (`front_user_select`); a front end without one takes the preselected user. Online
//! accounts (network service account, Nintendo Account authorization, tokens) are out of scope and fail; the two calls that put an
//! applet before the player answer "cancelled", as when they close it: a game knows that answer, and may stop at another. An async context's
//! completion event fires at once.

use super::{Applet, Text, on_big_stack, takeovers};
use crate::account::{
    PN_USER_ASK, PN_USER_NOBODY, PN_USERS_MAX, PnUid, PnUsers, pn_hz_uid_hex, pn_hz_user_image_why,
    pn_hz_user_save_dir, pn_hz_users_index, pn_hz_users_list, pn_hz_users_offer,
    pn_hz_users_picked, pn_hz_users_read,
};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CStr, OsStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null;
use std::sync::OnceLock;

const OK: u32 = 0;
const FAIL: u32 = 0x2a2;
/// Account module 124, description 1 (2124-0001): the player closed the applet.
const CANCELLED: u32 = 124 | 1 << 9;

unsafe extern "C" {
    /// The index of the picked user, -1 for a cancel, -2 when the front end has no picker (`front.h`).
    fn front_user_select(
        names: *const *const c_char,
        offered: *const c_int,
        n: c_int,
        preselected: c_int,
    ) -> c_int;
    fn hle_signal_system_event(event: *mut c_void);
}

/// nn::account::UserHandle. The third word is the SDK's session object; the host has none and writes a marker, which helps reading a dump
/// and which nothing checks: games also pass handles they built themselves ([`user_id`]).
#[repr(C)]
#[derive(Clone, Copy)]
struct Handle {
    uid: PnUid,
    session: u64,
}
const _: () = assert!(size_of::<Handle>() == 24);

impl Handle {
    fn of(uid: PnUid) -> Self {
        const MARKER: u64 = 0x5553_4552_484e_444c; // "USERHNDL"
        Self {
            uid,
            session: MARKER,
        }
    }
}

fn users() -> &'static PnUsers {
    static USERS: OnceLock<PnUsers> = OnceLock::new();
    unsafe extern "C" fn say(line: *const c_char) {
        log(format_args!("{}", Text(line)));
    }
    USERS.get_or_init(|| {
        let (list, start) = env_store::users();
        let text = |t: Option<&CStr>| t.map_or(null(), CStr::as_ptr);
        // SAFETY: C strings or null.
        unsafe { pn_hz_users_read(text(list), text(start), say) }
    })
}

/// The user the game starts with (`DM_USER`, else the first).
fn starting() -> PnUid {
    let users = users();
    users.user[users.start as usize].uid
}

/// # Safety
/// `uid` is null or a Uid.
unsafe fn index(uid: *const PnUid) -> Option<usize> {
    // SAFETY: the caller's contract.
    usize::try_from(unsafe { pn_hz_users_index(users(), uid) }).ok()
}

/// A user's save directory under the application's own, `base` (`DM_SAVE`, no trailing slash): `base` itself for the first user (the save
/// every earlier run kept) and for no user (the device save's caller), `base_user_<uid>` for every other. 1 when it is `base`. For
/// `hle_fs.c`, whose weak form is the single user's.
///
/// # Safety
/// As [`pn_hz_user_save_dir`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_account_save_dir(
    uid: *const PnUid,
    base: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> c_int {
    // SAFETY: the caller's contract.
    c_int::from(unsafe { pn_hz_user_save_dir(uid, base, out, cap) })
}

/// The save directory of the user the game starts with: what the companion runtime reads as the game's save (`rt-companion` `host/runtime.rs`).
///
/// # Safety
/// As [`dm_account_save_dir`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_account_start_save_dir(
    base: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> c_int {
    // SAFETY: the caller's contract.
    unsafe { dm_account_save_dir(&starting(), base, out, cap) }
}

/// The Uid of the user the game starts with; 1.
///
/// # Safety
/// `out` has room for its 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_account_start_uid(out: *mut c_void) -> c_int {
    // SAFETY: the caller's contract.
    unsafe { out.cast::<PnUid>().write_unaligned(starting()) };
    1
}

/// How many users the console has: `hle_fs.c` frees a save's mount name on Unmount only when there is more than one.
#[unsafe(no_mangle)]
pub extern "C" fn dm_account_users() -> c_int {
    users().count
}

extern "C" fn initialize() {
    users();
}

/// The lists of all users (qualified ones too: Super Mario 3D World + Bowser's Fury) and, for the open ones, of the preselected user.
unsafe extern "C" fn list<const OPEN: bool>(n: *mut c_int, out: *mut PnUid, max: c_int) -> u32 {
    // SAFETY: the game's count and room for `max` Uids.
    unsafe { *n = pn_hz_users_list(users(), out, max, OPEN) };
    OK
}

unsafe extern "C" fn count(n: *mut c_int) -> u32 {
    // SAFETY: the game's count.
    unsafe { *n = users().count };
    OK
}

/// UserSelectionSettings: the users not to offer (eight Uids at 0: a game lists the users that already have a save, for instance) and
/// isSkipEnabled at 0x80 (with one user to offer, the console takes it without showing the selector).
unsafe extern "C" fn show_selector(out: *mut PnUid, settings: *const u8) -> u32 {
    let _applet = Applet::enter(c"user selector");
    let users = users();
    // SAFETY: the game's settings.
    let offer = unsafe { pn_hz_users_offer(users, settings) };
    let mut pick = offer.pick;
    if pick == PN_USER_NOBODY {
        log(format_args!(
            "account: user selector: every user is on the game's list of users not to offer: cancelled"
        ));
        return CANCELLED;
    }
    if pick == PN_USER_ASK {
        let mut names = [null(); PN_USERS_MAX];
        for (name, user) in names.iter_mut().zip(&users.user) {
            *name = user.name.as_ptr();
        }
        // SAFETY: `count` names and flags; the offer is of these users.
        unsafe {
            let (names, offered) = (names.as_ptr(), offer.offered.as_ptr());
            let answer = front_user_select(names, offered, users.count, users.start);
            pick = pn_hz_users_picked(users, &offer, answer);
        }
        if pick == PN_USER_NOBODY {
            log(format_args!("account: user selector cancelled"));
            return CANCELLED;
        }
    }
    let user = &users.user[pick as usize];
    log(format_args!(
        "account: user selector: {} ({} of {} offered)",
        Text(user.name.as_ptr()),
        offer.count,
        users.count
    ));
    // SAFETY: the game's Uid.
    unsafe { *out = user.uid };
    OK
}

/// The users the system opened on the application's behalf: none. Mario 1.2.1 asks this first, reads only the count and falls back to
/// TryOpenPreselectedUser.
unsafe extern "C" fn pop_open(n: *mut c_int) {
    // SAFETY: the game's count.
    unsafe { *n = 0 };
}

/// Opens the preselected user, for the form that returns a bool and the one that returns `RESULT`. That one is the aborting form (Super
/// Mario Odyssey, SDK 7): without the hook the SDK's IPC call fails and aborts with no message. In SDK 6 the same symbol returns a
/// Result, and Fire Emblem: Three Houses skips its save mount when it is not zero (main+0x53b7e0): returning nothing left the handle's
/// address in w0, the game never mounted "save", and its loading screen waited forever for save:/system. SDK 7 and later ignore the 0.
unsafe extern "C" fn open_preselected<const RESULT: u32>(handle: *mut Handle) -> u32 {
    // SAFETY: the game's handle.
    unsafe { *handle = Handle::of(starting()) };
    RESULT
}

unsafe extern "C" fn last_opened(out: *mut PnUid) -> u32 {
    // SAFETY: the game's Uid.
    unsafe { *out = starting() };
    OK
}

unsafe extern "C" fn open(handle: *mut Handle, uid: *const PnUid) -> u32 {
    // SAFETY: the game's handle and Uid.
    unsafe { *handle = Handle::of(*uid) };
    OK
}

/// The SDK's accessor copies the Uid, the handle's first 16 bytes, and returns 0; it never reads the third word (FC 27:
/// nn::account::GetUserId sdk+0x1c0040 calls detail::GetUserId sdk+0x1bede0, ldp x8, x1, [x0]). EA SPORTS FC 27 passes a handle it built
/// and never filled for a second controller's player (third word 0x2; issue #239, nxnative 84e63860).
unsafe extern "C" fn user_id(out: *mut PnUid, handle: *const Handle) -> u32 {
    // SAFETY: the game's Uid and handle.
    unsafe { *out = (*handle).uid };
    OK
}

/// nn::account::Nickname is a `char[33]` in UTF-8. An unknown user has the name of the one who plays.
unsafe extern "C" fn nickname(name: *mut [c_char; 33], uid: *const PnUid) -> u32 {
    let users = users();
    // SAFETY: the game's Uid and Nickname.
    unsafe {
        let k = index(uid).unwrap_or(users.start as usize);
        *name = users.user[k].name;
    }
    OK
}

unsafe extern "C" fn exists(out: *mut u8, uid: *const PnUid) -> u32 {
    // SAFETY: the game's bool and Uid.
    unsafe { *out = index(uid).is_some().into() };
    OK
}

extern "C" fn show_creator() -> u32 {
    let _applet = Applet::enter(c"user creator");
    OK
}

/// The most bytes of a picture, as on the console.
const IMAGE_MAX: usize = 128 << 10;

/// The picture of a user without one (no `DM_USER_IMAGES`, no `<uid>.jpg`, or one refused): on the console every user has a picture, so a
/// game may load it without checking the result and decode it. Burnout Paradise Remastered (SDK 9.3.0, main+0x410b04) ignores
/// LoadProfileImage's result and runs nn::image::JpegDecoder on the buffer, whose Decode then fails its precondition with nothing loaded and
/// aborts after the intro movie (#2046). A 256 x 256 baseline JPEG (SOF0, 4:2:0) of one grey, 667 bytes, made with Pillow:
/// `Image.new("RGB", (256, 256), (0x9a, 0x9a, 0x9a)).save(f, "JPEG", quality=75, optimize=True)`.
static DEFAULT_IMAGE: [u8; 667] = {
    // everything between its first grey block and its last byte is 0
    #[rustfmt::skip]
    const HEAD: [u8; 281] = [
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
        0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08,
        0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0a, 0x0c, 0x14, 0x0d, 0x0c, 0x0b, 0x0b, 0x0c, 0x19, 0x12,
        0x13, 0x0f, 0x14, 0x1d, 0x1a, 0x1f, 0x1e, 0x1d, 0x1a, 0x1c, 0x1c, 0x20, 0x24, 0x2e, 0x27, 0x20,
        0x22, 0x2c, 0x23, 0x1c, 0x1c, 0x28, 0x37, 0x29, 0x2c, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1f, 0x27,
        0x39, 0x3d, 0x38, 0x32, 0x3c, 0x2e, 0x33, 0x34, 0x32, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x09, 0x09,
        0x09, 0x0c, 0x0b, 0x0c, 0x18, 0x0d, 0x0d, 0x18, 0x32, 0x21, 0x1c, 0x21, 0x32, 0x32, 0x32, 0x32,
        0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
        0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
        0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xff, 0xc0,
        0x00, 0x11, 0x08, 0x01, 0x00, 0x01, 0x00, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
        0x01, 0xff, 0xc4, 0x00, 0x15, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xc4,
        0x00, 0x14, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0xff, 0xc4, 0x00, 0x14, 0x11, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01,
        0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xb4,
    ];
    const TAIL: [u8; 3] = [0x03, 0xff, 0xd9];
    let mut image = [0; 667];
    let mut i = 0;
    while i < HEAD.len() {
        image[i] = HEAD[i];
        i += 1;
    }
    i = 0;
    while i < TAIL.len() {
        image[667 - TAIL.len() + i] = TAIL[i];
        i += 1;
    }
    image
};

/// The user's picture from the launcher (Settings, Users: dev.peanuts.users.UserImages): `<uid>.jpg` in `DM_USER_IMAGES`, the 256 x
/// 256 JPEG the console keeps for each user. `None` for a user without one, or with one a game's decoder may refuse.
unsafe fn image(uid: *const PnUid) -> Option<Vec<u8>> {
    let dir = env_store::user_images()?;
    // SAFETY: the game's Uid or null.
    unsafe { index(uid)? };
    let mut name = [0; 33];
    // SAFETY: a Uid, as it is one of a user's.
    unsafe { pn_hz_uid_hex(uid, name.as_mut_ptr()) };
    let name = format!("/{}.jpg", Text(name.as_ptr()));
    let path = [dir.to_bytes(), name.as_bytes()].concat();
    let path = Path::new(OsStr::from_bytes(&path));
    let mut image = Vec::with_capacity(IMAGE_MAX + 1);
    let file = File::open(path).ok()?;
    let _ = file.take(IMAGE_MAX as u64 + 1).read_to_end(&mut image);
    if image.len() < 4 || image.len() > IMAGE_MAX || image[..2] != [0xff, 0xd8] {
        log(format_args!(
            "[RED] account: {} is not a JPEG of at most 128 KiB: the default picture",
            path.display()
        ));
        return None;
    }
    // SAFETY: the picture's bytes.
    let why = unsafe { pn_hz_user_image_why(image.as_ptr(), image.len()) };
    if !why.is_null() {
        log(format_args!(
            "[RED] account: {} is {}, which a game's JPEG decoder may refuse: the default picture",
            path.display(),
            Text(why)
        ));
        return None;
    }
    Some(image)
}

/// A user's picture, cut to the game's buffer; the size is the whole picture's. An unknown user fails.
unsafe extern "C" fn load_image(n: *mut u64, buffer: *mut u8, size: u64, uid: *const PnUid) -> u32 {
    // SAFETY: the game's Uid or null.
    let own = unsafe { image(uid) };
    let picture = match &own {
        Some(image) => &image[..],
        // SAFETY: as above.
        None if unsafe { index(uid) }.is_some() => &DEFAULT_IMAGE,
        None => &[],
    };
    // SAFETY: the game's buffer of `size` bytes and its count.
    unsafe {
        if !buffer.is_null() {
            let len = picture.len().min(size as usize);
            buffer.copy_from_nonoverlapping(picture.as_ptr(), len);
        }
        if !n.is_null() {
            *n = picture.len() as u64;
        }
    }
    if picture.is_empty() { FAIL } else { OK }
}

// The calls that look at no argument, whatever they have.
extern "C" fn nothing() {}
extern "C" fn succeed() -> u32 {
    OK
}
extern "C" fn unavailable() -> u32 {
    FAIL
}
extern "C" fn cancelled() -> u32 {
    CANCELLED
}

/// LoadNetworkServiceAccountIdTokenCache: a token of 0 bytes.
unsafe extern "C" fn no_token(n: *mut u64) -> u32 {
    if !n.is_null() {
        // SAFETY: the game's size.
        unsafe { *n = 0 };
    }
    FAIL
}

/// The same for the authorization context's tokens and strings, whose size is the second argument.
unsafe extern "C" fn no_string(_context: *mut c_void, n: *mut u64) -> u32 {
    // SAFETY: the game's size or null.
    unsafe { no_token(n) }
}

unsafe extern "C" fn completed(_context: *mut c_void, event: *mut c_void) -> u32 {
    // SAFETY: the game's SystemEvent.
    unsafe { hle_signal_system_event(event) };
    OK
}

unsafe extern "C" fn done(_context: *mut c_void, done: *mut u8) -> u32 {
    // SAFETY: the game's bool.
    unsafe { *done = 1 };
    OK
}

unsafe extern "C" fn nsa_available(out: *mut u8) -> u32 {
    // SAFETY: the game's bool.
    unsafe { *out = 0 };
    OK
}

/// AsyncContext's move assignment: the object holds no state of the host's.
extern "C" fn itself(context: *mut c_void) -> *mut c_void {
    context
}

on_big_stack! {
    show_selector_big "pn_account_show_selector_bs" show_selector;
    show_creator_big "pn_account_show_creator_bs" show_creator;
    load_image_big "pn_account_load_image_bs" load_image;
}

takeovers! { pn_hle_account_force:
    c"_ZN2nn7account10InitializeEv" => initialize, c"connects to the acc:u0 account service; the host keeps the front end's users (DM_USERS)";
    c"_ZN2nn7account13ListOpenUsersEPiPNS0_3UidEi" => list::<true>, c"list of open users; the preselected user";
    c"_ZN2nn7account12ListAllUsersEPiPNS0_3UidEi" => list::<false>, c"list of all users (DM_USERS; Super Mario 3D World + Bowser's Fury)";
    c"_ZN2nn7account16ShowUserSelectorEPNS0_3UidERKNS0_21UserSelectionSettingsE" => show_selector_big, c"user selection applet; the front end's picker (DM_USERS), else the preselected user";
    c"_ZN2nn7account12PopOpenUsersEPiPNS0_10UserHandleEi" => pop_open, c"users opened by the system: none (the game falls back to the preselected user)";
    c"_ZN2nn7account13PushOpenUsersEv" => nothing, c"hand the open users to the next program: the host runs only this one";
    c"_ZN2nn7account22TryOpenPreselectedUserEPNS0_10UserHandleE" => open_preselected::<1>, c"user preselected at launch: DM_USER (returns bool)";
    c"_ZN2nn7account19OpenPreselectedUserEPNS0_10UserHandleE" => open_preselected::<OK>, c"user preselected at launch: DM_USER (returns a Result in SDK 6, later versions abort on failure)";
    c"_ZN2nn7account17GetLastOpenedUserEPNS0_3UidE" => last_opened, c"last opened user: the preselected user (Super Mario Odyssey)";
    c"_ZN2nn7account8OpenUserEPNS0_10UserHandleERKNS0_3UidE" => open, c"open user; the handle holds the Uid itself";
    c"_ZN2nn7account9GetUserIdEPNS0_3UidERKNS0_10UserHandleE" => user_id, c"gets the Uid from the handle";
    c"_ZN2nn7account11GetNicknameEPNS0_8NicknameERKNS0_3UidE" => nickname, c"user nickname: the user's name in DM_USERS (Player for the one default user)";
    c"_ZN2nn7account36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE" => cancelled, c"network service account, out of scope; cut: always unavailable";
    c"_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE" => unavailable, c"network service account, out of scope; cut";
    c"_ZN2nn7account37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE" => no_token, c"network service account token, out of scope; cut";
    c"_ZN2nn7account40ShowLicenseRequirementsForNetworkServiceERKNS0_10UserHandleE" => cancelled, c"online membership notice applet, out of scope; cut";
    c"_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm" => unavailable, c"cached Nintendo Account info: none linked, fails";
    c"_ZN2nn7account12AsyncContextC1Ev" => nothing, c"async context constructor; the host creates no IPC object";
    c"_ZN2nn7account44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE" => unavailable, c"network service account token, out of scope; cut";
    c"_ZN2nn7account12AsyncContext14GetSystemEventEPNS_2os11SystemEventE" => completed, c"async completion event; fires immediately";
    c"_ZN2nn7account12AsyncContext9GetResultEv" => unavailable, c"async result; networking is cut, always fails";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContextC1Ev" => nothing, c"Nintendo Account authorization, out of scope; the constructor writes no memory";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContextD1Ev" => nothing, c"Nintendo Account authorization, out of scope";
    c"_ZN2nn7account41CreateNintendoAccountAuthorizationRequestEPNS0_42NintendoAccountAuthorizationRequestContextERKNS0_10UserHandleERKNS0_45NintendoAccountAuthorizationRequestParametersEPvm" => unavailable, c"Nintendo Account authorization, out of scope; cut";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext14GetSystemEventEPNS_2os11SystemEventE" => completed, c"authorization completion event; fires immediately";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext34GetResultWithInteractionIfRequiredEv" => unavailable, c"authorization result; always fails";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext10GetIdTokenEPmPcm" => no_string, c"authorization token; always fails";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext20GetAuthorizationCodeEPmPcm" => no_string, c"authorization code; always fails";
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext8GetStateEPmPcm" => no_string, c"authorization state string; always fails";
    c"_ZN2nn7account12GetUserCountEPi" => count, c"user count (DM_USERS)";
    c"_ZN2nn7account18ListQualifiedUsersEPiPNS0_3UidEi" => list::<false>, c"list of qualified users: every user (DM_USERS)";
    c"_ZN2nn7account16GetUserExistenceEPbRKNS0_3UidE" => exists, c"whether a user exists: one of DM_USERS";
    c"_ZN2nn7account15ShowUserCreatorEv" => show_creator_big, c"user creation applet; users are added in the launcher's settings";
    c"_ZN2nn7account16LoadProfileImageEPmPvmRKNS0_3UidE" => load_image_big, c"user profile image: the user's picture from the launcher (DM_USER_IMAGES), else a default one; an unknown user fails";
    c"_ZN2nn7account27StoreSaveDataThumbnailImageERKNS0_3UidEPKvm" => succeed, c"save-data thumbnail for the system's data management screen; the host keeps none";
    c"_ZN2nn7account28DeleteSaveDataThumbnailImageERKNS0_3UidE" => succeed, c"save-data thumbnail; the host keeps none";
    c"_ZN2nn7account32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE" => nsa_available, c"network service account, out of scope; always unavailable";
    c"_ZN2nn7account9CloseUserERKNS0_10UserHandleE" => nothing, c"close user; the handle holds no session";
    c"_ZN2nn7account12AsyncContext6CancelEv" => succeed, c"async context cancel; no request";
    c"_ZN2nn7account12AsyncContext7HasDoneEPb" => done, c"async context: always done";
    c"_ZN2nn7account12AsyncContextD1Ev" => nothing, c"async context destructor; no session to close";
    c"_ZN2nn7account12AsyncContextaSEOS1_" => itself, c"async context move assignment; the object holds no host state";
}
