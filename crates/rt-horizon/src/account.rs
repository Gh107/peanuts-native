// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_account.c.
//! The users of the console as a game sees them (`nn::account`): who `DM_USERS` and `DM_USER` name, where each one's save is,
//! whom the user selector offers, and which profile picture a game can decode. The SDK's entry points, the pictures' files,
//! the launcher's picker and the log are `host_os/account.rs`'s.
//!
//! "More than one user, each with a save of its own" and "Users' profile pictures" in `peanuts-docs/reference/services.md`
//! have the story.

use std::ffi::{CStr, CString, c_char, c_int};

/// The console's limit.
pub const PN_USERS_MAX: usize = 8;

/// The bytes of a name (nn::account::Nickname has a 0 after them).
const NAME: usize = 32;

/// The hex digits of a Uid.
const HEX: usize = 32;

/// nn::account::Uid; all 0 is nobody.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnUid {
    pub v: [u64; 2],
}

/// The one user without `DM_USERS`, whose save is the application's own save directory: every earlier run kept it there.
const FIRST: PnUid = PnUid {
    v: [0x7862_6c00_0000_0001, 0x5357_4e41_5449_5645],
};

/// A user; the name is UTF-8 and ends with a 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnUser {
    pub uid: PnUid,
    pub name: [c_char; 33],
}

/// The console's users, at least one, and which of them the game starts with (the console's preselected user).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnUsers {
    pub user: [PnUser; PN_USERS_MAX],
    pub count: c_int,
    pub start: c_int,
}

/// Takes a line for the log.
pub type PnUserLog = unsafe extern "C" fn(line: *const c_char);

/// [`PnUserOffer::pick`]: the player chooses.
pub const PN_USER_ASK: c_int = -2;

/// [`PnUserOffer::pick`]: the game offers nobody. [`pn_hz_users_picked`]: the player closed the selector.
pub const PN_USER_NOBODY: c_int = -1;

/// Whom the user selector offers.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnUserOffer {
    /// 1 for each user the game offers.
    pub offered: [c_int; PN_USERS_MAX],
    pub count: c_int,
    /// The user taken without asking, [`PN_USER_ASK`] or [`PN_USER_NOBODY`].
    pub pick: c_int,
}

impl PnUid {
    /// The two words of 32 hex digits, whatever follows them.
    fn parse(text: &[u8]) -> Option<Self> {
        let mut uid = Self::default();
        for (i, &c) in text.get(..HEX)?.iter().enumerate() {
            let word = &mut uid.v[i / 16];
            *word = *word << 4 | u64::from(hex(c)?);
        }
        (!uid.is_nobody()).then_some(uid)
    }

    fn is_nobody(self) -> bool {
        self.v == [0, 0]
    }

    fn to_hex(self) -> String {
        format!("{:016x}{:016x}", self.v[0], self.v[1])
    }
}

impl PnUser {
    fn new(uid: PnUid, name: &[u8]) -> Self {
        let mut user = Self {
            uid,
            name: [0; NAME + 1],
        };
        for (to, &c) in user.name[..NAME].iter_mut().zip(name) {
            *to = c as c_char;
        }
        user
    }

    /// The name up to its 0.
    fn name(&self) -> Vec<u8> {
        let bytes = self.name.iter().map(|c| c.to_ne_bytes()[0]);
        bytes.take_while(|&c| c != 0).collect()
    }
}

impl PnUsers {
    fn all(&self) -> &[PnUser] {
        &self.user[..self.count.clamp(0, PN_USERS_MAX as c_int) as usize]
    }

    fn index(&self, uid: PnUid) -> Option<usize> {
        self.all().iter().position(|u| u.uid == uid)
    }

    fn add(&mut self, user: PnUser) {
        self.user[self.count as usize] = user;
        self.count += 1;
    }
}

fn hex(c: u8) -> Option<u8> {
    char::from(c).to_digit(16).map(|h| h as u8)
}

/// A name with its `%<hex><hex>` decoded, so that a comma in it does not end the entry; at most [`NAME`] bytes.
fn decoded(mut text: &[u8]) -> Vec<u8> {
    let mut name = Vec::new();
    while !text.is_empty() && name.len() < NAME {
        let escaped = match text {
            [b'%', high, low, ..] => hex(*high).zip(hex(*low)),
            _ => None,
        };
        let (c, used) = escaped.map_or((text[0], 1), |(high, low)| (high << 4 | low, 3));
        name.push(c);
        text = &text[used..];
    }
    name
}

/// The users `list` names, `<32 hex digits>:<name>` with commas between, and the one of them `start` names.
fn read(list: Option<&[u8]>, start: Option<&[u8]>, mut log: impl FnMut(&[&[u8]])) -> PnUsers {
    let mut users = PnUsers {
        user: [PnUser::new(PnUid::default(), b""); PN_USERS_MAX],
        count: 0,
        start: 0,
    };
    let mut rest = list.unwrap_or_default();
    while !rest.is_empty() && users.all().len() < PN_USERS_MAX {
        let end = rest.iter().position(|&c| c == b',');
        let entry = &rest[..end.unwrap_or(rest.len())];
        rest = end.map_or(&[], |end| &rest[end + 1..]);
        // an entry with nothing after its colon is none
        let user = match entry.get(HEX..) {
            Some([b':', name @ ..]) if !name.is_empty() => {
                PnUid::parse(entry).map(|uid| PnUser::new(uid, &decoded(name)))
            }
            _ => None,
        };
        match user {
            None => log(&[
                b"[RED] account: DM_USERS entry \"",
                &entry[..entry.len().min(60)],
                b"\" is not <32 hex digits>:<name>: left out",
            ]),
            Some(user) if users.index(user.uid).is_some() => log(&[
                b"[RED] account: DM_USERS names user ",
                &entry[..HEX],
                b" twice: the second is left out",
            ]),
            Some(user) => users.add(user),
        }
    }
    if users.count == 0 {
        users.add(PnUser::new(FIRST, b"Player"));
    }
    let count = users.all().len();
    for (k, user) in users.user[..count].iter_mut().enumerate() {
        if user.name[0] == 0 {
            *user = PnUser::new(user.uid, format!("Player {}", k + 1).as_bytes());
        }
    }
    if let Some(uid) = start.and_then(PnUid::parse) {
        match users.index(uid) {
            Some(k) => users.start = k as c_int,
            None => log(&[
                b"[RED] account: DM_USER ",
                start.unwrap_or_default(),
                format!(" is none of the {count} users: the first starts").as_bytes(),
            ]),
        }
    }
    if count > 1 || list.is_some() {
        let user = &users.user[users.start as usize];
        log(&[
            format!("account: {count} user(s), the game starts with ").as_bytes(),
            &user.name(),
            format!(" ({})", user.uid.to_hex()).as_bytes(),
        ]);
    }
    users
}

/// Whom the game offers: not the users it lists in its settings (those that already have a save, for instance). One user is
/// taken as they are, and so is the only one offered when the game allows that.
fn offer(users: &PnUsers, left_out: &[PnUid], skip: impl FnOnce() -> bool) -> PnUserOffer {
    let mut offer = PnUserOffer {
        offered: [0; PN_USERS_MAX],
        count: 0,
        pick: PN_USER_NOBODY,
    };
    for (k, user) in users.all().iter().enumerate() {
        if !left_out.contains(&user.uid) {
            offer.offered[k] = 1;
            offer.count += 1;
            offer.pick = k as c_int;
        }
    }
    if offer.count > 0 && users.count != 1 && !(offer.count == 1 && skip()) {
        offer.pick = PN_USER_ASK;
    }
    offer
}

/// The user the front end's picker answered, if the game offers them. Without a picker (-2) the one the game starts with, else
/// the last one offered.
fn picked(users: &PnUsers, offer: &PnUserOffer, answer: c_int) -> Option<usize> {
    let offered = |k: &usize| offer.offered[..users.all().len()].get(*k) == Some(&1);
    if answer == -2 {
        let start = usize::try_from(users.start).ok().filter(offered);
        return start.or_else(|| (0..PN_USERS_MAX).rev().find(offered));
    }
    usize::try_from(answer).ok().filter(offered)
}

/// Why a game may not be able to decode a picture; `None` when it can. The console keeps a baseline JPEG (SOF0) of 8 bits, 256 x
/// 256, with one or three components, and nn::image::JpegDecoder refuses other kinds. A game that does not look at the result then
/// aborts, as with no picture at all (#2046).
fn image_why(b: &[u8]) -> Option<&'static CStr> {
    const UNREADABLE: Option<&CStr> = Some(c"not a readable JPEG");
    const NO_FRAME: Option<&CStr> = Some(c"a JPEG with no frame header");
    let mut at = 2;
    while let Some(&[mark, marker, high, low]) = b.get(at..at + 4) {
        if mark != 0xff {
            return UNREADABLE;
        }
        match marker {
            0xff => {
                at += 1; // a fill byte
                continue;
            }
            0xd8 | 0x01 | 0xd0..=0xd7 => {
                at += 2; // no length
                continue;
            }
            0xd9 | 0xda => return NO_FRAME, // the end, or a scan, before any frame
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([high, low]));
        let Some(segment) = b.get(at + 4..at + 2 + len) else {
            return UNREADABLE; // a length below 2 too
        };
        match marker {
            0xc4 | 0xc8 | 0xcc => {}
            0xc0 => {
                let &[bits, h1, h0, w1, w0, components, ..] = segment else {
                    return UNREADABLE;
                };
                return if bits != 8 {
                    Some(c"a JPEG of more than 8 bits")
                } else if [h1, h0, w1, w0] != [1, 0, 1, 0] {
                    Some(c"a JPEG that is not 256 x 256")
                } else if components != 1 && components != 3 {
                    Some(c"a JPEG with neither one nor three components")
                } else {
                    None
                };
            }
            0xc2 => return Some(c"a progressive JPEG"),
            0xc1..=0xcf => return Some(c"a JPEG that is not baseline"),
            _ => {}
        }
        at += 2 + len;
    }
    NO_FRAME
}

/// The bytes of a C string; none at null.
///
/// # Safety
/// `text` is null or ends with a 0, and outlives the result.
unsafe fn bytes<'a>(text: *const c_char) -> Option<&'a [u8]> {
    // SAFETY: the caller's contract.
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_bytes())
}

/// The console's users: `list` is `DM_USERS`, `start` `DM_USER`, each null when not set. What is wrong with them and who starts go
/// to `log`.
///
/// # Safety
/// The two are null or end with a 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_users_read(
    list: *const c_char,
    start: *const c_char,
    log: PnUserLog,
) -> PnUsers {
    // SAFETY: the caller's contract.
    let (list, start) = unsafe { (bytes(list), bytes(start)) };
    read(list, start, |parts| {
        // no part has a 0 in it: they are of C strings
        let line = CString::new(parts.concat()).unwrap_or_default();
        // SAFETY: the line ends with a 0.
        unsafe { log(line.as_ptr()) }
    })
}

/// List all qualified users in console order, or only the preselected open user.
/// Returns the number of Uids written.
///
/// # Safety
/// `users` comes from `pn_hz_users_read`. A non-null `out` must have room for
/// the requested Uids (at most PN_USERS_MAX) and must not overlap `users`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_users_list(
    users: *const PnUsers,
    out: *mut PnUid,
    max: c_int,
    open_only: bool,
) -> c_int {
    if out.is_null() || max <= 0 {
        return 0;
    }
    // SAFETY: the caller supplies a console with a valid preselected user.
    let users = unsafe { &*users };
    let list = if open_only {
        std::slice::from_ref(&users.user[users.start as usize])
    } else {
        users.all()
    };
    let count = list.len().min(max as usize);
    for (i, user) in list[..count].iter().enumerate() {
        // SAFETY: the caller provides space for count Uids at any alignment.
        unsafe { out.add(i).write_unaligned(user.uid) };
    }
    count as c_int
}

/// Which user has the Uid; -1 for none of them, and for null.
///
/// # Safety
/// `users` is from [`pn_hz_users_read`]; `uid` is null or a Uid at any address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_users_index(users: *const PnUsers, uid: *const PnUid) -> c_int {
    if uid.is_null() {
        return -1;
    }
    // SAFETY: the caller's contract.
    let (users, uid) = unsafe { (&*users, uid.read_unaligned()) };
    users.index(uid).map_or(-1, |k| k as c_int)
}

/// The Uid as 32 hex digits and a 0: the name of the user's files.
///
/// # Safety
/// `uid` is a Uid at any address; `out` has room for 33 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_uid_hex(uid: *const PnUid, out: *mut c_char) {
    // SAFETY: the caller's contract.
    unsafe { put(&[uid.read_unaligned().to_hex().as_bytes()], out, HEX + 1) }
}

/// The parts one after the other, cut to `cap` bytes with the 0 after them.
///
/// # Safety
/// `out` has room for `cap` bytes and overlaps no part.
unsafe fn put(parts: &[&[u8]], out: *mut c_char, cap: usize) {
    let Some(room) = cap.checked_sub(1) else {
        return;
    };
    let text = parts.concat();
    let n = text.len().min(room);
    // SAFETY: the caller's contract; `n` is less than `cap`.
    unsafe {
        out.cast::<u8>().copy_from_nonoverlapping(text.as_ptr(), n);
        out.add(n).write(0);
    }
}

/// The save directory of a user, cut to `cap` bytes with its 0: `base` itself (true) for the first user and for nobody (null too:
/// the device save), `<base>_user_<uid>` for another. The launcher names it the same (`Users.saveDir`).
///
/// # Safety
/// `uid` is null or a Uid at any address, `base` ends with a 0; `out` has room for `cap` bytes and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_user_save_dir(
    uid: *const PnUid,
    base: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe {
        let base = CStr::from_ptr(base).to_bytes();
        let uid = if uid.is_null() {
            FIRST
        } else {
            uid.read_unaligned()
        };
        let own = uid == FIRST || uid.is_nobody();
        if own {
            put(&[base], out, cap);
        } else {
            put(&[base, b"_user_", uid.to_hex().as_bytes()], out, cap);
        }
        own
    }
}

/// Whom the user selector offers.
///
/// # Safety
/// `users` is from [`pn_hz_users_read`]; `settings` is null or an nn::account::UserSelectionSettings: eight Uids not to offer, and
/// at 0x80 whether the only one offered is taken without asking.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_users_offer(
    users: *const PnUsers,
    settings: *const u8,
) -> PnUserOffer {
    // SAFETY: the caller's contract.
    unsafe {
        if settings.is_null() {
            return offer(&*users, &[], || false);
        }
        let left_out: [PnUid; 8] = settings.cast::<[PnUid; 8]>().read_unaligned();
        offer(&*users, &left_out, || settings.add(0x80).read() != 0)
    }
}

/// The user the selector gives the game after the front end's picker answered (`front_user_select`), or [`PN_USER_NOBODY`].
///
/// # Safety
/// `users` is from [`pn_hz_users_read`], `offer` from [`pn_hz_users_offer`] of them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_users_picked(
    users: *const PnUsers,
    offer: *const PnUserOffer,
    answer: c_int,
) -> c_int {
    // SAFETY: the caller's contract.
    let picked = unsafe { picked(&*users, &*offer, answer) };
    picked.map_or(PN_USER_NOBODY, |k| k as c_int)
}

/// What is wrong with a user's picture, for the log, or null when a game can decode it. The first two bytes are not looked at.
///
/// # Safety
/// `image` has `n` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_user_image_why(image: *const u8, n: usize) -> *const c_char {
    // SAFETY: the caller's contract.
    let why = image_why(unsafe { std::slice::from_raw_parts(image, n) });
    why.map_or(std::ptr::null(), CStr::as_ptr)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0000000000000000000000000000000a";
    const B: &str = "000000000000000B0000000000000000";

    fn uid(high: u64, low: u64) -> PnUid {
        PnUid { v: [high, low] }
    }

    /// The users and the log.
    fn users(list: Option<&str>, start: Option<&str>) -> (PnUsers, Vec<String>) {
        let mut log = Vec::new();
        let users = read(list.map(str::as_bytes), start.map(str::as_bytes), |parts| {
            log.push(String::from_utf8_lossy(&parts.concat()).into_owned())
        });
        (users, log)
    }

    fn names(users: &PnUsers) -> Vec<String> {
        let names = users.all().iter().map(|u| u.name());
        names.map(|n| String::from_utf8(n).unwrap()).collect()
    }

    #[test]
    fn without_a_list_there_is_the_one_user() {
        let (one, log) = users(None, None);
        assert_eq!(
            (one.all()[0].uid, names(&one)),
            (FIRST, vec!["Player".into()])
        );
        assert_eq!(log, [""; 0]);
        let (empty, log) = users(Some(""), Some(""));
        assert_eq!(empty, one);
        let first =
            "account: 1 user(s), the game starts with Player (78626c000000000153574e4154495645)";
        assert_eq!(log, [first]);
    }

    #[test]
    fn a_list_names_the_users_and_who_starts() {
        let (two, log) = users(Some(&format!("{A}:Caf%C3%A9%2c%3A%,{B}:%4")), Some(B));
        assert_eq!(names(&two), ["Café,:%", "%4"]);
        assert_eq!(
            (two.all()[0].uid, two.all()[1].uid),
            (uid(0, 10), uid(11, 0))
        );
        assert_eq!(two.start, 1);
        assert_eq!(
            log,
            ["account: 2 user(s), the game starts with %4 (000000000000000b0000000000000000)"]
        );
        // what follows the digits of DM_USER does not count, and one that is no Uid is as none
        assert_eq!(
            users(Some(&format!("{A}:a,{B}:b")), Some(&format!("{B}:b")))
                .0
                .start,
            1
        );
        assert_eq!(users(Some(&format!("{A}:a")), Some("b")).1.len(), 1);
        let (two, log) = users(Some(&format!("{A}:a,{B}:b")), Some(&A.replace('a', "c")));
        assert_eq!(two.start, 0);
        let none = "[RED] account: DM_USER 0000000000000000000000000000000c is none of the 2 users: the first starts";
        assert_eq!(log[0], none);
    }

    #[test]
    fn a_name_has_at_most_32_bytes_and_is_never_empty() {
        let long = "x".repeat(31) + "%41%42";
        let (three, _) = users(Some(&format!("{B}:{long},{A}:%00abc")), None);
        assert_eq!(names(&three), ["x".repeat(31) + "A", "Player 2".into()]);
    }

    #[test]
    fn a_bad_entry_is_left_out_and_said() {
        let zero = "0".repeat(32);
        let bad = format!("{A}:,,x{A}:x,{zero}:z,{A}:a,{}:b,{A} c", A.to_uppercase());
        let (one, log) = users(Some(&bad), None);
        assert_eq!(names(&one), ["a"]);
        assert_eq!(log.len(), 7);
        assert_eq!(
            log[1],
            "[RED] account: DM_USERS entry \"\" is not <32 hex digits>:<name>: left out"
        );
        let twice = "[RED] account: DM_USERS names user 0000000000000000000000000000000A twice: the second is left out";
        assert_eq!(log[4], twice);
        let long = "y".repeat(70);
        assert!(users(Some(&long), None).1[0].contains(&format!("\"{}\"", "y".repeat(60))));
    }

    fn many(n: u64) -> PnUsers {
        let list: Vec<String> = (1..=n).map(|k| format!("{k:032x}:u")).collect();
        users(Some(&list.join(",")), None).0
    }

    #[test]
    fn lists_respect_capacity_and_the_preselected_user() {
        let mut users = many(3);
        users.start = 2;
        let sentinel = uid(0, 99);
        let mut out = [sentinel; 4];
        // SAFETY: the output holds every user and never overlaps the console.
        unsafe {
            assert_eq!(pn_hz_users_list(&users, std::ptr::null_mut(), 3, false), 0);
            assert_eq!(pn_hz_users_list(&users, out.as_mut_ptr(), -1, false), 0);
            assert_eq!(pn_hz_users_list(&users, out.as_mut_ptr(), 0, true), 0);
            assert_eq!(out, [sentinel; 4]);
            assert_eq!(pn_hz_users_list(&users, out.as_mut_ptr(), 3, true), 1);
            assert_eq!(out, [uid(0, 3), sentinel, sentinel, sentinel]);
            assert_eq!(pn_hz_users_list(&users, out.as_mut_ptr(), 2, false), 2);
            assert_eq!(out, [uid(0, 1), uid(0, 2), sentinel, sentinel]);
            assert_eq!(pn_hz_users_list(&users, out.as_mut_ptr(), 4, false), 3);
            assert_eq!(out[2..], [uid(0, 3), sentinel]);
        }
    }

    #[test]
    fn a_console_has_eight_users() {
        assert_eq!((many(8).count, many(9).count), (8, 8));
        assert_eq!(many(9).index(uid(0, 9)), None);
        let (users, last) = (many(3), uid(0, 3));
        // SAFETY: the users and the Uid are there, or it is null.
        unsafe {
            assert_eq!(pn_hz_users_index(&users, &last), 2);
            assert_eq!(pn_hz_users_index(&users, &uid(3, 0)), -1);
            assert_eq!(pn_hz_users_index(&users, std::ptr::null()), -1);
        }
    }

    #[test]
    fn each_user_has_a_save_of_their_own() {
        let dir = |uid: Option<PnUid>, cap: usize| {
            let mut out = [0x55u8; 99];
            let uid = uid.as_ref().map_or(std::ptr::null(), |u| u);
            // SAFETY: `out` has room for `cap` bytes.
            let own =
                unsafe { pn_hz_user_save_dir(uid, c"/s".as_ptr(), out.as_mut_ptr().cast(), cap) };
            assert!(out[cap..].iter().all(|&c| c == 0x55));
            let text = CStr::from_bytes_until_nul(&out).map(CStr::to_str);
            (own, text.unwrap_or(Ok("")).unwrap().to_owned())
        };
        for own in [None, Some(FIRST), Some(uid(0, 0))] {
            assert_eq!(dir(own, 90), (true, "/s".into()));
        }
        let other = "/s_user_000000000000000a00000000000000ff";
        assert_eq!(dir(Some(uid(10, 255)), 90), (false, other.into()));
        assert_eq!(dir(Some(uid(10, 255)), 9), (false, "/s_user_".into()));
        assert_eq!(
            (dir(None, 1), dir(None, 0)),
            ((true, "".into()), (true, "".into()))
        );
    }

    #[test]
    fn the_selector_offers_whom_the_game_does_not_leave_out() {
        let three = many(3);
        let pick = |left_out: &[PnUid], skip| offer(&three, left_out, || skip).pick;
        assert_eq!(pick(&[], true), PN_USER_ASK);
        let one = [uid(0, 1), uid(0, 2)];
        assert_eq!((pick(&one, true), pick(&one, false)), (2, PN_USER_ASK));
        let everyone = [uid(0, 1), uid(0, 2), uid(0, 3)];
        assert_eq!(pick(&everyone, true), PN_USER_NOBODY);
        // the only user of the console is not asked, but may be left out
        assert_eq!(offer(&many(1), &[], || false).pick, 0);
        assert_eq!(offer(&many(1), &one, || true).pick, PN_USER_NOBODY);
        let mut settings = [0u8; 0x82];
        settings[1] = 1; // a Uid at an odd address
        settings[0x81] = 1;
        // SAFETY: the whole settings are there.
        let offer = unsafe { pn_hz_users_offer(&many(2), settings.as_ptr().add(1)) };
        assert_eq!(
            (offer.offered[..3].to_vec(), offer.pick),
            (vec![1, 1, 0], -2)
        );
    }

    #[test]
    fn the_pickers_answer_is_one_of_those_offered() {
        let mut three = many(3);
        let some = offer(&three, &[uid(0, 2)], || false);
        let answer = |users: &PnUsers, k| picked(users, &some, k);
        assert_eq!((answer(&three, 0), answer(&three, 2)), (Some(0), Some(2)));
        for k in [-3, -1, 1, 3, 8, c_int::MAX, c_int::MIN] {
            assert_eq!(answer(&three, k), None, "{k}");
        }
        // no picker
        assert_eq!(answer(&three, -2), Some(0));
        three.start = 1;
        assert_eq!(answer(&three, -2), Some(2));
    }

    #[test]
    fn a_picture_is_one_a_game_can_decode() {
        const START: [u8; 4] = [0xff, 0xd8, 0xff, 0xff]; // with a fill byte
        const TABLE: [u8; 6] = [0xff, 0xc4, 0, 4, 9, 9];
        let frame = |marker, bits, height: u8, components| {
            let head = [0xff, marker, 0, 8, bits, height, 0, 1, 0, components];
            [&START[..3], &TABLE, &[0xff, 0xd0], &head].concat()
        };
        let why = |b: &[u8]| image_why(b).map(|w| w.to_str().unwrap());
        assert_eq!(
            (why(&frame(0xc0, 8, 1, 3)), why(&frame(0xc0, 8, 1, 1))),
            (None, None)
        );
        let not = "a JPEG that is not baseline";
        for (bad, said) in [
            (frame(0xc2, 8, 1, 3), "a progressive JPEG"),
            (frame(0xc1, 8, 1, 3), not),
            (frame(0xc9, 8, 1, 3), not),
            (frame(0xc0, 12, 1, 3), "a JPEG of more than 8 bits"),
            (frame(0xc0, 8, 2, 3), "a JPEG that is not 256 x 256"),
            (
                frame(0xc0, 8, 1, 4),
                "a JPEG with neither one nor three components",
            ),
            (frame(0xd9, 8, 1, 3), "a JPEG with no frame header"),
            (START.into(), "a JPEG with no frame header"),
            (vec![], "a JPEG with no frame header"),
            (b"\x89PNG\r\n".into(), "not a readable JPEG"),
            (vec![0xff, 0xd8, 0xff, 0xe0, 0, 1], "not a readable JPEG"),
            (vec![0xff, 0xd8, 0xff, 0xe0, 0, 3], "not a readable JPEG"),
            (
                vec![0xff, 0xd8, 0xff, 0xc0, 0, 7, 8, 1, 0, 1, 0],
                "not a readable JPEG",
            ),
        ] {
            assert_eq!(why(&bad), Some(said), "{bad:x?}");
        }
    }
}
