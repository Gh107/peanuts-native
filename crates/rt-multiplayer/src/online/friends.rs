// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Peanuts Online session state, play history ("met" list), and Horizon `FriendImpl` snapshot store.

use crate::shared::sanitize::clean_bmp_name;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

/// Size of a Horizon `FriendImpl` entry in bytes.
pub const PN_FRIEND_SIZE: usize = 0x200;
/// Size of a Horizon `UserPresenceImpl` entry in bytes.
pub const PN_FRIEND_PRESENCE_SIZE: usize = 0xE0;
/// Size of the `app_field` payload inside `UserPresenceImpl` in bytes.
pub const PN_FRIEND_APP_FIELD_SIZE: usize = 0xC0;
/// Maximum number of friends kept in the online friend list snapshot.
pub const PN_FRIEND_MAX: usize = 300;
const MET_MAX: usize = 12;
const NAME_B: usize = 64;

const FRIEND_NICK_CAP: usize = 33;
const FRIEND_FILTER_SIZE: usize = 16;
const FRIEND_UID_LEN: usize = 16;

// Horizon FriendImpl byte offsets.
const OFF_OWNER_UID: usize = 0x000;
const OFF_NSA_ID: usize = 0x010;
const OFF_NICKNAME: usize = 0x018;
const OFF_PRESENCE_UID: usize = 0x040;
const OFF_LAST_UPDATE_TIME: usize = 0x050;
const OFF_PRESENCE_STATUS: usize = 0x058;
const OFF_SAME_PRESENCE_GROUP_APP: usize = 0x05C;
const OFF_APP_FIELD: usize = 0x060;
const OFF_IS_FAVORITE: usize = 0x120;
const OFF_IS_NEW: usize = 0x121;
const OFF_IS_VALID: usize = 0x128;

// Horizon FriendFilter presence modes.
const PRESENCE_FILTER_NONE: u32 = 0;
const PRESENCE_FILTER_ONLINE: u32 = 1;
const PRESENCE_FILTER_ONLINE_PLAY: u32 = 2;
const PRESENCE_FILTER_ONLINE_OR_ONLINE_PLAY: u32 = 3;

#[derive(Clone)]
pub(crate) struct FriendRecord {
    pub(crate) nsa_id: u64,
    pub(crate) status: i32,
    pub(crate) is_favorite: bool,
    pub(crate) app_id: u64,
    pub(crate) updated_at: u64,
    pub(crate) nickname: Vec<u8>,
    pub(crate) app_field: [u8; PN_FRIEND_APP_FIELD_SIZE],
}

#[derive(Clone, Copy, Default)]
struct FriendFilter {
    presence: u32,
    is_favorite_only: bool,
    same_app_only: bool,
    same_app_played_only: bool,
    arbitrary_app_played_only: bool,
    group_id: u64,
}

impl FriendFilter {
    fn from_bytes(bytes: &[u8; FRIEND_FILTER_SIZE]) -> Self {
        Self {
            presence: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            is_favorite_only: bytes[4] != 0,
            same_app_only: bytes[5] != 0,
            same_app_played_only: bytes[6] != 0,
            arbitrary_app_played_only: bytes[7] != 0,
            group_id: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
        }
    }

    fn target_app(self, active_title_id: u64) -> u64 {
        if self.group_id != 0 {
            self.group_id
        } else {
            active_title_id
        }
    }

    fn matches(self, friend: &FriendRecord, active_title_id: u64) -> bool {
        let presence_ok = match self.presence {
            PRESENCE_FILTER_NONE => true,
            PRESENCE_FILTER_ONLINE => friend.status >= 1,
            PRESENCE_FILTER_ONLINE_PLAY => friend.status == 2,
            PRESENCE_FILTER_ONLINE_OR_ONLINE_PLAY => friend.status == 1 || friend.status == 2,
            _ => false,
        };
        if !presence_ok {
            return false;
        }
        if self.is_favorite_only && !friend.is_favorite {
            return false;
        }
        let target_app = self.target_app(active_title_id);
        let same_app = friend.app_id != 0 && friend.app_id == target_app;
        if (self.same_app_only || self.same_app_played_only) && !same_app {
            return false;
        }
        if self.arbitrary_app_played_only && friend.app_id == 0 {
            return false;
        }
        true
    }
}

struct FriendsState {
    met: Vec<String>,
    friends: Vec<FriendRecord>,
    active_title_id: u64,
}

impl FriendsState {
    const fn new() -> Self {
        Self {
            met: Vec::new(),
            friends: Vec::new(),
            active_title_id: 0,
        }
    }
}

static SESSION: AtomicI32 = AtomicI32::new(0);
static STATE: Mutex<FriendsState> = Mutex::new(FriendsState::new());

fn lock_state() -> std::sync::MutexGuard<'static, FriendsState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn decode_app_field(b64: &[u8]) -> [u8; PN_FRIEND_APP_FIELD_SIZE] {
    let mut out = [0u8; PN_FRIEND_APP_FIELD_SIZE];
    if b64.is_empty() {
        return out;
    }
    let decoded = STANDARD
        .decode(b64)
        .or_else(|_| STANDARD_NO_PAD.decode(b64))
        .or_else(|_| URL_SAFE.decode(b64))
        .or_else(|_| URL_SAFE_NO_PAD.decode(b64));
    if let Ok(bytes) = decoded {
        if bytes.len() <= PN_FRIEND_APP_FIELD_SIZE {
            out[..bytes.len()].copy_from_slice(&bytes);
        }
    }
    out
}

fn parse_ascii_u64(bytes: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(bytes).ok()?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn parse_app_id_hex(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return Some(0);
    }
    if bytes.len() != 16 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let s = std::str::from_utf8(bytes).ok()?;
    u64::from_str_radix(s, 16).ok()
}

/// Parses a newline-delimited friend TSV specification into up to [`PN_FRIEND_MAX`] entries.
///
/// Each non-empty line must match:
/// `<nsa_id_u64>\t<status_0_1_2>\t<favorite_0_1>\t<app_id_hex_or_empty>\t<updated_at_u64>\t<nickname>\t<app_field_b64_or_empty>`
pub(crate) fn parse_friends_spec_bytes(spec: &[u8]) -> Vec<FriendRecord> {
    let mut out = Vec::new();
    for raw_line in spec.split(|&b| b == b'\n') {
        if out.len() >= PN_FRIEND_MAX {
            break;
        }
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(|&b| b == b'\t');
        let (Some(id_b), Some(status_b), Some(fav_b), Some(app_b), Some(updated_b), Some(nick_b)) = (
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
            cols.next(),
        ) else {
            continue;
        };
        let app_field_b = cols.next().unwrap_or(b"");
        if cols.next().is_some() {
            continue;
        }
        let Some(nsa_id) = parse_ascii_u64(id_b).filter(|&v| v > 0) else {
            continue;
        };
        let Some(status) = parse_ascii_u64(status_b).filter(|&v| v <= 2) else {
            continue;
        };
        let is_favorite = match fav_b {
            b"0" => false,
            b"1" => true,
            _ => continue,
        };
        let Some(app_id) = parse_app_id_hex(app_b) else {
            continue;
        };
        let Some(updated_at) = parse_ascii_u64(updated_b) else {
            continue;
        };
        let nickname = clean_bmp_name(nick_b, FRIEND_NICK_CAP);
        let app_field = decode_app_field(app_field_b);
        out.push(FriendRecord {
            nsa_id,
            status: status as i32,
            is_favorite,
            app_id,
            updated_at,
            nickname,
            app_field,
        });
    }
    out
}

#[cfg(test)]
pub(crate) fn parse_friends_spec(spec: &str, _active_title_id: u64) -> Vec<FriendRecord> {
    parse_friends_spec_bytes(spec.as_bytes())
}

fn write_friend_entry(
    dst: &mut [u8],
    owner: &[u8; FRIEND_UID_LEN],
    friend: &FriendRecord,
    target_app: u64,
) {
    dst.fill(0);
    dst[OFF_OWNER_UID..OFF_OWNER_UID + FRIEND_UID_LEN].copy_from_slice(owner);
    dst[OFF_NSA_ID..OFF_NSA_ID + 8].copy_from_slice(&friend.nsa_id.to_le_bytes());
    let nick_len = friend.nickname.len().min(FRIEND_NICK_CAP - 1);
    dst[OFF_NICKNAME..OFF_NICKNAME + nick_len].copy_from_slice(&friend.nickname[..nick_len]);
    dst[OFF_PRESENCE_UID..OFF_PRESENCE_UID + FRIEND_UID_LEN].copy_from_slice(owner);
    dst[OFF_LAST_UPDATE_TIME..OFF_LAST_UPDATE_TIME + 8]
        .copy_from_slice(&(friend.updated_at as i64).to_le_bytes());
    dst[OFF_PRESENCE_STATUS..OFF_PRESENCE_STATUS + 4].copy_from_slice(&friend.status.to_le_bytes());
    dst[OFF_SAME_PRESENCE_GROUP_APP] = u8::from(friend.app_id != 0 && friend.app_id == target_app);
    dst[OFF_APP_FIELD..OFF_APP_FIELD + PN_FRIEND_APP_FIELD_SIZE].copy_from_slice(&friend.app_field);
    dst[OFF_IS_FAVORITE] = u8::from(friend.is_favorite);
    dst[OFF_IS_NEW] = 0;
    dst[OFF_IS_VALID] = 1;
}

pub(crate) fn set_friends_spec_bytes(spec: &[u8], active_title_id: u64) -> usize {
    let friends = parse_friends_spec_bytes(spec);
    let count = friends.len();
    let mut state = lock_state();
    state.friends = friends;
    state.active_title_id = active_title_id;
    count
}

#[cfg(test)]
pub(crate) fn set_friends_spec_str(spec: &str, active_title_id: u64) -> usize {
    set_friends_spec_bytes(spec.as_bytes(), active_title_id)
}

pub(crate) fn clear_friends() {
    let mut state = lock_state();
    state.friends.clear();
    state.active_title_id = 0;
}

/// Returns `1` when an online session is currently open, or `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mp_online_session() -> c_int {
    catch_unwind(|| SESSION.load(Ordering::Acquire)).unwrap_or(0)
}

/// Alias declared in `engine/peanuts/net/pn_net.h` for `pn_ssl.c`.
/// cbindgen:ignore
#[unsafe(no_mangle)]
pub extern "C" fn pn_online_session() -> c_int {
    pn_mp_online_session()
}

/// Marks the online session open or closed; closing clears play history.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mp_online_session_set(open: bool) {
    let _ = catch_unwind(|| {
        SESSION.store(i32::from(open), Ordering::Release);
        if !open {
            lock_state().met.clear();
        }
    });
}

/// Records another player's name in the session play history (capped at [`MET_MAX`], deduplicated,
/// never filtered against the local display name).
///
/// Returns `0` for empty/invalid/full, `1` when added, or `2` when already listed.
///
/// # Safety
/// When non-null, `other_name` must be readable for `name_cap` bytes and `out_total` writable for one `c_int`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_add_play_history(
    other_name: *const c_char,
    name_cap: usize,
    out_total: *mut c_int,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        let write_total = |n: usize| {
            if !out_total.is_null() {
                // SAFETY: caller guarantees `out_total` is writable when non-null.
                unsafe { *out_total = n as c_int };
            }
        };
        if other_name.is_null() || name_cap == 0 {
            let total = lock_state().met.len();
            write_total(total);
            return 0;
        }
        // SAFETY: caller guarantees `other_name` is readable for `name_cap` bytes.
        let raw = unsafe { slice::from_raw_parts(other_name.cast::<u8>(), name_cap) };
        let cleaned = clean_bmp_name(raw, NAME_B);
        if cleaned.is_empty() {
            let total = lock_state().met.len();
            write_total(total);
            return 0;
        }
        let Ok(name) = String::from_utf8(cleaned) else {
            let total = lock_state().met.len();
            write_total(total);
            return 0;
        };
        let mut state = lock_state();
        if state.met.iter().any(|existing| existing == &name) {
            write_total(state.met.len());
            return 2;
        }
        if state.met.len() >= MET_MAX {
            state.met.remove(0);
        }
        state.met.push(name);
        write_total(state.met.len());
        1
    }))
    .unwrap_or(0)
}

/// Writes the newline-separated session play-history list into `out`, dropping whole names that
/// do not fit alongside the trailing NUL byte. Returns bytes written excluding NUL.
///
/// # Safety
/// When non-null, `out` must be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_players(out: *mut c_char, cap: usize) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() || cap == 0 {
            return 0;
        }
        let max_len = cap - 1;
        let state = lock_state();
        // SAFETY: caller guarantees `out` is writable for `cap` bytes.
        let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
        let mut written = 0usize;
        for name in &state.met {
            let nb = name.as_bytes();
            let sep = usize::from(written > 0);
            if written + sep + nb.len() > max_len {
                break;
            }
            if sep != 0 {
                dst[written] = b'\n';
                written += 1;
            }
            dst[written..written + nb.len()].copy_from_slice(nb);
            written += nb.len();
        }
        dst[written] = 0;
        written
    }))
    .unwrap_or(0)
}

/// Alias declared in `engine/peanuts/net/pn_net.h`, for `rt-companion`'s `host/bridge.rs`.
/// cbindgen:ignore
///
/// # Safety
/// When non-null, `out` must be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_online_players(out: *mut c_char, cap: usize) -> usize {
    // SAFETY: same contract as `pn_mp_online_players`.
    unsafe { pn_mp_online_players(out, cap) }
}

/// Upstream `GetPlayHistoryRegistrationKey` callback signature.
pub type PnPlayHistoryKeyFn =
    Option<unsafe extern "C" fn(*mut c_void, *const c_void, c_int) -> u32>;

/// Delegates `GetPlayHistoryRegistrationKey` to `upstream` when Peanuts Co-op shares the run,
/// otherwise succeeds without modifying `key`.
///
/// # Safety
/// `key` and `uid` are forwarded unchanged to `upstream` when provided.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_play_history_key(
    key: *mut c_void,
    uid: *const c_void,
    local: u32,
    upstream: PnPlayHistoryKeyFn,
) -> u32 {
    if let Some(up) = upstream {
        // SAFETY: caller supplies the valid Horizon pointers and upstream function.
        return unsafe { up(key, uid, local as c_int) };
    }
    0
}

#[cfg(any(all(target_os = "android", target_arch = "aarch64"), test))]
fn record_play_history(other: *const c_void, _mine: *const c_void) {
    static MET_LOGS: AtomicI32 = AtomicI32::new(0);
    let mut total = 0;
    let name_ptr = other.cast::<c_char>();
    // SAFETY: `InAppScreenName` starts with a 64-byte name field (or null).
    let rc = unsafe { pn_mp_online_add_play_history(name_ptr, NAME_B, &mut total) };
    if MET_LOGS.fetch_add(1, Ordering::Relaxed) < 6 {
        if rc == 0 {
            rt_config::log::log(format_args!(
                "online: friends AddPlayHistory: no name left after cleaning"
            ));
        } else {
            let status = if rc == 2 {
                "a name already listed"
            } else {
                "a name kept"
            };
            rt_config::log::log(format_args!(
                "online: friends AddPlayHistory: {status}, {total} in the list"
            ));
        }
    }
}

/// cbindgen:ignore
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
mod android_hooks {
    use super::*;
    use crate::online::force::{ForceEntry, pn_force_big_stub};
    use crate::online::presence::{
        pn_mp_online_presence_commit, pn_mp_online_presence_init, pn_mp_online_presence_set_desc,
    };
    use std::ffi::CStr;

    const RES_OK: u32 = 0;
    const WHY: &CStr = c"online (engine/peanuts/net): friends, backed by rt-multiplayer";
    const KEY: &CStr = c"_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb";

    unsafe extern "C" {
        fn dm_coop_has_node() -> c_int;
        fn pn_upstream(name: *const c_char) -> *mut c_void;
    }

    fn seen(counter: &AtomicI32, what: &str) {
        if counter.fetch_add(1, Ordering::Relaxed) < 3 {
            rt_config::log::log(format_args!("online: friends {what}"));
        }
    }

    extern "C" fn fr_open(_u: *const c_void) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "DeclareOpenOnlinePlaySession");
        pn_mp_online_session_set(true);
        RES_OK
    }
    extern "C" fn fr_close(_u: *const c_void) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "DeclareCloseOnlinePlaySession");
        pn_mp_online_session_set(false);
        RES_OK
    }
    unsafe extern "C" fn fr_key(key: *mut c_void, u: *const c_void, local: u32) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        let upstream = if unsafe { dm_coop_has_node() } != 0 {
            let ptr = unsafe { pn_upstream(KEY.as_ptr()) };
            if ptr.is_null() {
                None
            } else {
                // SAFETY: `pn_upstream` returns upstream's matching `GetPlayHistoryRegistrationKey` symbol.
                Some(unsafe {
                    std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*mut c_void, *const c_void, c_int) -> u32,
                    >(ptr)
                })
            }
        } else {
            None
        };
        if upstream.is_some() {
            seen(&N, "GetPlayHistoryRegistrationKey (local wireless's)");
        } else {
            seen(&N, "GetPlayHistoryRegistrationKey");
        }
        unsafe { pn_mp_online_play_history_key(key, u, local, upstream) }
    }
    extern "C" fn fr_add_u(
        _u: *const c_void,
        _k: *const c_void,
        a: *const c_void,
        b: *const c_void,
    ) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "AddPlayHistory");
        record_play_history(a, b);
        RES_OK
    }
    extern "C" fn fr_add(_k: *const c_void, a: *const c_void, b: *const c_void) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "AddPlayHistory");
        record_play_history(a, b);
        RES_OK
    }
    unsafe extern "C" fn fr_list_u(
        n: *mut c_int,
        f: *mut c_void,
        u: *const c_void,
        off: c_int,
        cap: c_int,
        flt: *const c_void,
    ) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "GetFriendList");
        unsafe { pn_mp_online_friends_get_list(n, f.cast(), u.cast(), off, cap, flt.cast()) as u32 }
    }
    unsafe extern "C" fn fr_list(
        n: *mut c_int,
        f: *mut c_void,
        off: c_int,
        cap: c_int,
        flt: *const c_void,
    ) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "GetFriendList");
        unsafe {
            pn_mp_online_friends_get_list(n, f.cast(), std::ptr::null(), off, cap, flt.cast())
                as u32
        }
    }
    unsafe extern "C" fn fr_list_ids_u(
        n: *mut c_int,
        ids: *mut c_void,
        _u: *const c_void,
        off: c_int,
        cap: c_int,
        flt: *const c_void,
    ) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "GetFriendList (ids)");
        unsafe { pn_mp_online_friends_get_ids(n, ids.cast(), off, cap, flt.cast()) as u32 }
    }
    unsafe extern "C" fn fr_list_ids(
        n: *mut c_int,
        ids: *mut c_void,
        off: c_int,
        cap: c_int,
        flt: *const c_void,
    ) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "GetFriendList (ids)");
        unsafe { pn_mp_online_friends_get_ids(n, ids.cast(), off, cap, flt.cast()) as u32 }
    }
    unsafe extern "C" fn fr_update_info(
        f: *mut c_void,
        u: *const c_void,
        ids: *const c_void,
        cnt: c_int,
    ) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "UpdateFriendInfo");
        unsafe { pn_mp_online_friends_update_info(f.cast(), u.cast(), ids.cast(), cnt) as u32 }
    }
    unsafe extern "C" fn fr_pres_init(self_ptr: *mut c_void, u: *const c_void) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "UserPresence::Initialize");
        unsafe { pn_mp_online_presence_init(self_ptr.cast(), u.cast()) };
        RES_OK
    }
    unsafe extern "C" fn fr_pres_desc(_self_ptr: *mut c_void, d: *const c_char) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "UserPresence::SetDescription");
        unsafe { pn_mp_online_presence_set_desc(d) };
        RES_OK
    }
    unsafe extern "C" fn fr_pres_commit(self_ptr: *mut c_void) -> u32 {
        static N: AtomicI32 = AtomicI32::new(0);
        seen(&N, "UserPresence::Commit");
        unsafe { pn_mp_online_presence_commit(self_ptr.cast()) };
        RES_OK
    }

    pn_force_big_stub!(pn_mp_fr_open_bs, fr_open);
    pn_force_big_stub!(pn_mp_fr_close_bs, fr_close);
    pn_force_big_stub!(pn_mp_fr_key_bs, fr_key);
    pn_force_big_stub!(pn_mp_fr_add_u_bs, fr_add_u);
    pn_force_big_stub!(pn_mp_fr_add_bs, fr_add);
    pn_force_big_stub!(pn_mp_fr_list_u_bs, fr_list_u);
    pn_force_big_stub!(pn_mp_fr_list_bs, fr_list);
    pn_force_big_stub!(pn_mp_fr_list_ids_u_bs, fr_list_ids_u);
    pn_force_big_stub!(pn_mp_fr_list_ids_bs, fr_list_ids);
    pn_force_big_stub!(pn_mp_fr_update_info_bs, fr_update_info);
    pn_force_big_stub!(pn_mp_fr_pres_init_bs, fr_pres_init);
    pn_force_big_stub!(pn_mp_fr_pres_desc_bs, fr_pres_desc);
    pn_force_big_stub!(pn_mp_fr_pres_commit_bs, fr_pres_commit);

    #[unsafe(no_mangle)]
    #[unsafe(link_section = "pnforce")]
    static pn_friends_force: [ForceEntry; 13] = [
        ForceEntry {
            name: c"_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE".as_ptr(),
            function: (&raw const pn_mp_fr_open_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE".as_ptr(),
            function: (&raw const pn_mp_fr_close_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: KEY.as_ptr(),
            function: (&raw const pn_mp_fr_key_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_".as_ptr(),
            function: (&raw const pn_mp_fr_add_u_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends14AddPlayHistoryERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameES6_".as_ptr(),
            function: (&raw const pn_mp_fr_add_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE".as_ptr(),
            function: (&raw const pn_mp_fr_list_u_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends13GetFriendListEPiPNS0_6FriendEiiRKNS0_12FriendFilterE".as_ptr(),
            function: (&raw const pn_mp_fr_list_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEiiRKNS0_12FriendFilterE".as_ptr(),
            function: (&raw const pn_mp_fr_list_ids_u_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdEiiRKNS0_12FriendFilterE".as_ptr(),
            function: (&raw const pn_mp_fr_list_ids_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi".as_ptr(),
            function: (&raw const pn_mp_fr_update_info_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends12UserPresence10InitializeERKNS_7account3UidE".as_ptr(),
            function: (&raw const pn_mp_fr_pres_init_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends12UserPresence14SetDescriptionEPKc".as_ptr(),
            function: (&raw const pn_mp_fr_pres_desc_bs).cast(),
            why: WHY.as_ptr(),
        },
        ForceEntry {
            name: c"_ZN2nn7friends12UserPresence6CommitEv".as_ptr(),
            function: (&raw const pn_mp_fr_pres_commit_bs).cast(),
            why: WHY.as_ptr(),
        },
    ];
}

/// Replaces the online friend list from a NUL-terminated TSV `spec` and records `active_title_id`.
///
/// # Safety
/// When non-null, `spec` must be a NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_friends_set_spec(
    spec: *const c_char,
    active_title_id: u64,
) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        if spec.is_null() {
            clear_friends();
            return 0;
        }
        // SAFETY: caller guarantees `spec` is a NUL-terminated C string.
        let bytes = unsafe { CStr::from_ptr(spec).to_bytes() };
        set_friends_spec_bytes(bytes, active_title_id)
    }))
    .unwrap_or(0)
}

/// Clears all stored online friend entries and resets the active title ID.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mp_online_friends_clear() {
    let _ = catch_unwind(clear_friends);
}

unsafe fn read_uid(uid_16: *const u8) -> [u8; FRIEND_UID_LEN] {
    let mut owner = [0u8; FRIEND_UID_LEN];
    if !uid_16.is_null() {
        // SAFETY: caller guarantees `uid_16` is readable for 16 bytes when non-null.
        let src = unsafe { slice::from_raw_parts(uid_16, FRIEND_UID_LEN) };
        owner.copy_from_slice(src);
    }
    owner
}

unsafe fn read_filter(filter_16: *const u8) -> FriendFilter {
    if filter_16.is_null() {
        return FriendFilter::default();
    }
    // SAFETY: caller guarantees `filter_16` is readable for 16 bytes when non-null.
    let src = unsafe { slice::from_raw_parts(filter_16, FRIEND_FILTER_SIZE) };
    let Ok(arr): Result<&[u8; FRIEND_FILTER_SIZE], _> = src.try_into() else {
        return FriendFilter::default();
    };
    FriendFilter::from_bytes(arr)
}

/// Writes up to `cap` filtered `FriendImpl` (`0x200`-byte) entries starting at `offset`.
/// Always returns `0`.
///
/// # Safety
/// `out_count` must be writable for one `c_int`, `out_friends` writable for `cap * PN_FRIEND_SIZE`
/// bytes when `cap > 0`, `uid_16` readable for 16 bytes when non-null, and `filter_16` readable for
/// 16 bytes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_friends_get_list(
    out_count: *mut c_int,
    out_friends: *mut u8,
    uid_16: *const u8,
    offset: c_int,
    cap: c_int,
    filter_16: *const u8,
) -> c_int {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !out_count.is_null() {
            // SAFETY: caller guarantees `out_count` is writable when non-null.
            unsafe { *out_count = 0 };
        }
        if out_count.is_null() || out_friends.is_null() || offset < 0 || cap <= 0 {
            return;
        }
        // SAFETY: contracts documented above.
        let (owner, filter) = unsafe { (read_uid(uid_16), read_filter(filter_16)) };
        let state = lock_state();
        let target_app = filter.target_app(state.active_title_id);
        let mut written = 0usize;
        for friend in state
            .friends
            .iter()
            .filter(|f| filter.matches(f, state.active_title_id))
            .skip(offset as usize)
            .take(cap as usize)
        {
            // SAFETY: caller guarantees space for `cap * PN_FRIEND_SIZE` bytes at `out_friends`.
            let dst = unsafe {
                slice::from_raw_parts_mut(out_friends.add(written * PN_FRIEND_SIZE), PN_FRIEND_SIZE)
            };
            write_friend_entry(dst, &owner, friend, target_app);
            written += 1;
        }
        // SAFETY: `out_count` is verified non-null above.
        unsafe { *out_count = written as c_int };
    }));
    0
}

/// Writes up to `cap` filtered friend `nsa_id` values starting at `offset`. Always returns `0`.
///
/// # Safety
/// `out_count` must be writable for one `c_int`, `out_ids` writable for `cap` `u64` values when
/// `cap > 0`, and `filter_16` readable for 16 bytes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_friends_get_ids(
    out_count: *mut c_int,
    out_ids: *mut u64,
    offset: c_int,
    cap: c_int,
    filter_16: *const u8,
) -> c_int {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !out_count.is_null() {
            // SAFETY: caller guarantees `out_count` is writable when non-null.
            unsafe { *out_count = 0 };
        }
        if out_count.is_null() || out_ids.is_null() || offset < 0 || cap <= 0 {
            return;
        }
        // SAFETY: caller guarantees `filter_16` is readable for 16 bytes when non-null.
        let filter = unsafe { read_filter(filter_16) };
        let state = lock_state();
        let mut written = 0usize;
        for friend in state
            .friends
            .iter()
            .filter(|f| filter.matches(f, state.active_title_id))
            .skip(offset as usize)
            .take(cap as usize)
        {
            // SAFETY: caller guarantees space for `cap` `u64` entries at `out_ids`.
            unsafe { *out_ids.add(written) = friend.nsa_id };
            written += 1;
        }
        // SAFETY: `out_count` is verified non-null above.
        unsafe { *out_count = written as c_int };
    }));
    0
}

/// Writes `count` `FriendImpl` (`0x200`-byte) entries matching `nsa_ids`; unknown IDs receive a
/// zeroed entry with `is_valid = 0`. Always returns `0`.
///
/// # Safety
/// When `count > 0`, `out_friends` must be writable for `count * PN_FRIEND_SIZE` bytes and
/// `nsa_ids` readable for `count` `u64` values; `uid_16` must be readable for 16 bytes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_friends_update_info(
    out_friends: *mut u8,
    uid_16: *const u8,
    nsa_ids: *const u64,
    count: c_int,
) -> c_int {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if out_friends.is_null() || nsa_ids.is_null() || count <= 0 {
            return;
        }
        // SAFETY: caller guarantees `uid_16` is readable for 16 bytes when non-null.
        let owner = unsafe { read_uid(uid_16) };
        let state = lock_state();
        let target_app = state.active_title_id;
        for i in 0..count as usize {
            let Some(offset) = i.checked_mul(PN_FRIEND_SIZE) else {
                break;
            };
            // SAFETY: caller guarantees `nsa_ids` has `count` elements and `out_friends` fits `count` entries.
            let (id, dst) = unsafe {
                (
                    *nsa_ids.add(i),
                    slice::from_raw_parts_mut(out_friends.add(offset), PN_FRIEND_SIZE),
                )
            };
            if let Some(friend) = state.friends.iter().find(|f| id != 0 && f.nsa_id == id) {
                write_friend_entry(dst, &owner, friend, target_app);
            } else {
                dst.fill(0);
            }
        }
    }));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::TEST_LOCK;

    fn make_filter(
        presence: u32,
        favorite_only: bool,
        same_app_only: bool,
        same_app_played_only: bool,
        arbitrary_app_played_only: bool,
        group_id: u64,
    ) -> [u8; FRIEND_FILTER_SIZE] {
        let mut buf = [0u8; FRIEND_FILTER_SIZE];
        buf[0..4].copy_from_slice(&presence.to_le_bytes());
        buf[4] = u8::from(favorite_only);
        buf[5] = u8::from(same_app_only);
        buf[6] = u8::from(same_app_played_only);
        buf[7] = u8::from(arbitrary_app_played_only);
        buf[8..16].copy_from_slice(&group_id.to_le_bytes());
        buf
    }

    #[test]
    fn parse_friends_spec_validates_fields_and_app_field_variants() {
        let std_b64 = STANDARD.encode([0x11, 0x22, 0x33]);
        let url_no_pad = URL_SAFE_NO_PAD.encode([0xFB, 0xEF, 0xFF, 0x01]);
        let oversized = STANDARD.encode([0x55u8; PN_FRIEND_APP_FIELD_SIZE + 1]);
        let spec = format!(
            concat!(
                "101\t2\t1\t0100000000000001\t1700000000\t  Alice \u{202E}😀  \t{std_b64}\r\n",
                "\n",
                "0\t1\t0\t\t1\tZeroId\t\n",
                "102\t3\t0\t\t1\tBadStatus\t\n",
                "103\t1\t2\t\t1\tBadFav\t\n",
                "104\t1\t0\t1234\t1\tBadAppId\t\n",
                "105\t1\t0\t\tnotnum\tBadTime\t\n",
                "106\t1\t0\t\t1\n",
                "107\t1\t0\t\t50\tBob\t{url_no_pad}\n",
                "108\t0\t0\t0100000000000002\t60\tCara\t{oversized}\n",
                "109\t2\t0\t\t70\tDan\t!!!bad!!!\n",
                "110\t1\t1\t\t80\tNoLastCol\n"
            ),
            std_b64 = std_b64,
            url_no_pad = url_no_pad,
            oversized = oversized,
        );
        let parsed = parse_friends_spec(&spec, 0x0100000000000001);
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].nsa_id, 101);
        assert_eq!(parsed[0].status, 2);
        assert!(parsed[0].is_favorite);
        assert_eq!(parsed[0].app_id, 0x0100000000000001);
        assert_eq!(parsed[0].updated_at, 1_700_000_000);
        assert_eq!(parsed[0].nickname, b"Alice");
        assert_eq!(&parsed[0].app_field[..4], &[0x11, 0x22, 0x33, 0x00]);

        assert_eq!(parsed[1].nsa_id, 107);
        assert_eq!(&parsed[1].app_field[..5], &[0xFB, 0xEF, 0xFF, 0x01, 0x00]);

        // Oversized and malformed base64 leave app_field zeroed.
        assert_eq!(parsed[2].nsa_id, 108);
        assert!(parsed[2].app_field.iter().all(|&b| b == 0));
        assert_eq!(parsed[3].nsa_id, 109);
        assert!(parsed[3].app_field.iter().all(|&b| b == 0));
        assert_eq!(parsed[4].nsa_id, 110);
        assert_eq!(parsed[4].nickname, b"NoLastCol");
    }

    #[test]
    fn parse_friends_spec_caps_at_300_entries() {
        let mut spec = String::new();
        for i in 1..=350u64 {
            spec.push_str(&format!("{i}\t1\t0\t\t{i}\tP{i}\t\n"));
        }
        assert_eq!(parse_friends_spec(&spec, 0).len(), PN_FRIEND_MAX);
    }

    #[test]
    fn friend_impl_layout_filtering_pagination_and_update_info() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let title_a = 0x0100000000000001u64;
        let title_b = 0x0100000000000002u64;
        let b64 = STANDARD.encode([0xAA, 0xBB, 0xCC]);
        let spec = format!(
            "11\t2\t1\t{title_a:016x}\t100\tAlice\t{b64}\n\
             22\t1\t0\t{title_b:016x}\t200\tBob\t\n\
             33\t0\t1\t\t300\tCara\t\n"
        );
        assert_eq!(set_friends_spec_str(&spec, title_a), 3);

        let uid: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut buf = [0xFFu8; PN_FRIEND_SIZE * 3];
        let mut count = -1;
        let rc = unsafe {
            pn_mp_online_friends_get_list(
                &mut count,
                buf.as_mut_ptr(),
                uid.as_ptr(),
                0,
                3,
                std::ptr::null(),
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(count, 3);

        let e0 = &buf[..PN_FRIEND_SIZE];
        assert_eq!(&e0[0x000..0x010], &uid);
        assert_eq!(u64::from_le_bytes(e0[0x010..0x018].try_into().unwrap()), 11);
        assert_eq!(&e0[0x018..0x01E], b"Alice\0");
        assert_eq!(e0[0x038], 0);
        assert_eq!(&e0[0x040..0x050], &uid);
        assert_eq!(
            i64::from_le_bytes(e0[0x050..0x058].try_into().unwrap()),
            100
        );
        assert_eq!(i32::from_le_bytes(e0[0x058..0x05C].try_into().unwrap()), 2);
        assert_eq!(e0[0x05C], 1);
        assert_eq!(&e0[0x060..0x064], &[0xAA, 0xBB, 0xCC, 0x00]);
        assert_eq!(e0[0x120], 1);
        assert_eq!(e0[0x121], 0);
        assert_eq!(e0[0x128], 1);

        // Second friend plays title_b, so is_same_presence_group_application is 0 for title_a.
        let e1 = &buf[PN_FRIEND_SIZE..PN_FRIEND_SIZE * 2];
        assert_eq!(e1[0x05C], 0);
        assert_eq!(e1[0x120], 0);
        assert_eq!(e1[0x128], 1);

        // Filter: OnlinePlay (2), favorite only.
        let f_online_play = make_filter(2, true, false, false, false, 0);
        let mut ids = [0u64; 3];
        unsafe {
            assert_eq!(
                pn_mp_online_friends_get_ids(
                    &mut count,
                    ids.as_mut_ptr(),
                    0,
                    3,
                    f_online_play.as_ptr()
                ),
                0
            );
        }
        assert_eq!(count, 1);
        assert_eq!(ids[0], 11);

        // Filter: group_id overrides active_title_id for same_app_only.
        let f_group_b = make_filter(0, false, true, false, false, title_b);
        unsafe {
            assert_eq!(
                pn_mp_online_friends_get_ids(
                    &mut count,
                    ids.as_mut_ptr(),
                    0,
                    3,
                    f_group_b.as_ptr()
                ),
                0
            );
            assert_eq!((count, ids[0]), (1, 22));
            assert_eq!(
                pn_mp_online_friends_get_list(
                    &mut count,
                    buf.as_mut_ptr(),
                    uid.as_ptr(),
                    0,
                    1,
                    f_group_b.as_ptr()
                ),
                0
            );
            assert_eq!(count, 1);
            assert_eq!(buf[0x05C], 1);
        }

        // Filter: OnlineOrOnlinePlay (3) with offset=1, cap=2 returns only friend 22.
        let f_online_or_play = make_filter(3, false, false, false, false, 0);
        unsafe {
            pn_mp_online_friends_get_ids(
                &mut count,
                ids.as_mut_ptr(),
                1,
                2,
                f_online_or_play.as_ptr(),
            );
        }
        assert_eq!((count, ids[0]), (1, 22));

        // Filter: arbitrary_app_played_only matches 11 and 22, not 33.
        let f_any_app = make_filter(0, false, false, false, true, 0);
        unsafe {
            pn_mp_online_friends_get_ids(&mut count, ids.as_mut_ptr(), 0, 3, f_any_app.as_ptr());
        }
        assert_eq!((count, ids[0], ids[1]), (2, 11, 22));

        // Negative offset or non-positive cap yields 0 entries.
        unsafe {
            pn_mp_online_friends_get_ids(&mut count, ids.as_mut_ptr(), -1, 3, std::ptr::null());
            assert_eq!(count, 0);
            pn_mp_online_friends_get_ids(&mut count, ids.as_mut_ptr(), 0, 0, std::ptr::null());
            assert_eq!(count, 0);
        }

        // update_info writes valid entry for known ID and zeroed entry (is_valid=0) for unknown ID.
        let query = [999u64, 22];
        let mut out = [0xAAu8; PN_FRIEND_SIZE * 2];
        unsafe {
            assert_eq!(
                pn_mp_online_friends_update_info(out.as_mut_ptr(), uid.as_ptr(), query.as_ptr(), 2),
                0
            );
        }
        assert!(out[..PN_FRIEND_SIZE].iter().all(|&b| b == 0));
        assert_eq!(out[PN_FRIEND_SIZE + 0x128], 1);
        assert_eq!(
            u64::from_le_bytes(
                out[PN_FRIEND_SIZE + 0x010..PN_FRIEND_SIZE + 0x018]
                    .try_into()
                    .unwrap()
            ),
            22
        );

        pn_mp_online_friends_clear();
        unsafe {
            pn_mp_online_friends_get_ids(&mut count, ids.as_mut_ptr(), 0, 3, std::ptr::null());
        }
        assert_eq!(count, 0);
    }

    #[test]
    fn session_and_play_history_dedupe_cap_and_format() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        pn_mp_online_session_set(false);
        assert_eq!(pn_mp_online_session(), 0);
        pn_mp_online_session_set(true);
        assert_eq!(pn_mp_online_session(), 1);

        let mut total = -1;
        unsafe {
            // Empty or stripped-only returns 0.
            assert_eq!(
                pn_mp_online_add_play_history(c"  \u{200B} ".as_ptr(), 16, &mut total),
                0
            );
            assert_eq!(total, 0);
            // Add first player -> 1, duplicate -> 2.
            assert_eq!(
                pn_mp_online_add_play_history(c"Player".as_ptr(), 64, &mut total),
                1
            );
            assert_eq!(total, 1);
            assert_eq!(
                pn_mp_online_add_play_history(c"  Player  ".as_ptr(), 64, &mut total),
                2
            );
            assert_eq!(total, 1);
            // Respects name_cap truncation.
            assert_eq!(
                pn_mp_online_add_play_history(b"LongName".as_ptr().cast(), 4, &mut total),
                1
            );
            assert_eq!(total, 2);

            // Fill up to MET_MAX (12) and verify the 13th evicts the oldest entry (FIFO).
            for i in 2..MET_MAX {
                let name = format!("P{i}\0");
                assert_eq!(
                    pn_mp_online_add_play_history(name.as_ptr().cast(), name.len(), &mut total),
                    1
                );
            }
            assert_eq!(total, MET_MAX as c_int);
            assert_eq!(
                pn_mp_online_add_play_history(c"Overflow".as_ptr(), 16, &mut total),
                1
            );
            assert_eq!(total, MET_MAX as c_int);

            // Output stops at the first name that does not fit alongside NUL (prefix order).
            let mut small = [0x7Fu8; 10];
            let n = pn_mp_online_players(small.as_mut_ptr().cast(), small.len());
            assert_eq!(&small[..n], b"Long\nP2");
            assert_eq!(small[n], 0);
            let mut all = [0u8; 128];
            let all_n = pn_mp_online_players(all.as_mut_ptr().cast(), all.len());
            let joined = std::str::from_utf8(&all[..all_n]).unwrap();
            assert!(!joined.contains("Player"));
            assert!(joined.ends_with("\nOverflow"));
        }

        // Closing the session clears play history.
        pn_mp_online_session_set(false);
        assert_eq!(pn_mp_online_session(), 0);
        let mut buf = [0x7Fu8; 16];
        let n = unsafe { pn_mp_online_players(buf.as_mut_ptr().cast(), buf.len()) };
        assert_eq!(n, 0);
        assert_eq!(buf[0], 0);
    }

    #[test]
    fn aliases_record_helper_and_play_history_key_delegation() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        pn_mp_online_session_set(false);
        assert_eq!(pn_online_session(), 0);
        pn_mp_online_session_set(true);
        assert_eq!(pn_online_session(), 1);

        let mut mine = [0u8; NAME_B];
        mine[..5].copy_from_slice(b"David");
        let mut same = [0u8; NAME_B];
        same[..5].copy_from_slice(b"David");
        record_play_history(same.as_ptr().cast(), mine.as_ptr().cast());
        let mut buf = [0u8; 32];
        let n = unsafe { pn_online_players(buf.as_mut_ptr().cast(), buf.len()) };
        assert_eq!(&buf[..n], b"David");

        unsafe extern "C" fn mock_up(key: *mut c_void, uid: *const c_void, local: c_int) -> u32 {
            let out = unsafe { std::slice::from_raw_parts_mut(key.cast::<u8>(), 4) };
            let src = unsafe { std::slice::from_raw_parts(uid.cast::<u8>(), 1) };
            out[0] = 1;
            out[1] = src[0];
            out[2] = local as u8;
            out[3] = 0x5A;
            0x1234
        }

        let mut key = [0u8; 4];
        let uid = [0x77u8; 16];
        assert_eq!(
            unsafe {
                pn_mp_online_play_history_key(key.as_mut_ptr().cast(), uid.as_ptr().cast(), 1, None)
            },
            0
        );
        assert_eq!(key, [0, 0, 0, 0]);
        assert_eq!(
            unsafe {
                pn_mp_online_play_history_key(
                    key.as_mut_ptr().cast(),
                    uid.as_ptr().cast(),
                    1,
                    Some(mock_up),
                )
            },
            0x1234
        );
        assert_eq!(key, [1, 0x77, 1, 0x5A]);
        pn_mp_online_session_set(false);
    }
}
