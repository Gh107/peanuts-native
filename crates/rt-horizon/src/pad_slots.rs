// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/pad_slots.h.
//! Which physical controller is which player (`crates/rt-horizon/src/host_os/launcher/devices.rs` keeps the slots, under its lock).
//!
//! Each controller holds one slot, slot p is player p + 1 ([`crate::pads`] gives its npad). A connecting controller takes, in this order:
//! a free slot whose last holder had its name (the same controller reconnected gets its player back; a controller has no identity
//! across a reconnect, so two of one model may trade places), player 1 when it is free, the lowest slot no controller has held yet
//! (so a slot stays kept for a controller that went away while others are in use), then the lowest free slot. With every slot held
//! it gets none (-1).
//!
//! A disconnected controller frees its slot and leaves its name on it. The owner is any pointer that stays the same while the
//! controller is connected; it is only ever compared, never read through.

use std::ffi::{CStr, c_char, c_void};

use crate::pads::PN_PAD_PLAYERS;

/// A controller's name in a slot, with its NUL.
pub const PN_PAD_NAME: usize = 64;

type Name = [c_char; PN_PAD_NAME];
const NO_NAME: Name = [0; PN_PAD_NAME];

/// The players' controllers. All zero: none has been connected.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnPadSlots {
    /// The controller on each slot, NULL: free.
    pub owner: [*const c_void; PN_PAD_PLAYERS],
    /// The name of each slot's last holder, cut to fit; empty: never held.
    pub last: [[c_char; PN_PAD_NAME]; PN_PAD_PLAYERS],
    /// The time of each slot's last button press, 0: none since it connected.
    pub pressed: [u64; PN_PAD_PLAYERS],
}

/// What moves with a controller from slot to slot.
#[derive(Clone, Copy)]
struct Holder {
    owner: *const c_void,
    last: Name,
    pressed: u64,
}

const NOBODY: Holder = Holder {
    owner: std::ptr::null(),
    last: NO_NAME,
    pressed: 0,
};

/// The bytes of a slot's name, without the NUL.
fn text(name: &Name) -> impl Iterator<Item = u8> + '_ {
    name.iter().map(|&c| c as u8).take_while(|&c| c != 0)
}

fn index(slot: Option<usize>) -> i32 {
    slot.map_or(-1, |s| s as i32)
}

impl PnPadSlots {
    fn holder(&self, slot: usize) -> Holder {
        Holder {
            owner: self.owner[slot],
            last: self.last[slot],
            pressed: self.pressed[slot],
        }
    }

    fn put(&mut self, slot: usize, h: Holder) {
        self.owner[slot] = h.owner;
        self.last[slot] = h.last;
        self.pressed[slot] = h.pressed;
    }

    fn swap(&mut self, a: usize, b: usize) {
        let (was_a, was_b) = (self.holder(a), self.holder(b));
        self.put(a, was_b);
        self.put(b, was_a);
    }

    fn free(&self, slot: usize) -> bool {
        self.owner[slot].is_null()
    }

    fn of(&self, owner: *const c_void) -> Option<usize> {
        if owner.is_null() {
            return None;
        }
        self.owner.iter().position(|&o| o == owner)
    }

    fn take(&mut self, owner: *const c_void, name: &[u8]) -> Option<usize> {
        if owner.is_null() {
            return None;
        }
        if let Some(held) = self.of(owner) {
            return Some(held);
        }
        let find =
            |rule: &dyn Fn(usize) -> bool| (0..PN_PAD_PLAYERS).find(|&i| self.free(i) && rule(i));
        // (the whole name is compared: one too long for a slot is never found again)
        let slot = find(&|i| !name.is_empty() && text(&self.last[i]).eq(name.iter().copied()))
            .or_else(|| find(&|i| i == 0))
            .or_else(|| find(&|i| self.last[i][0] == 0))
            .or_else(|| find(&|_| true))?;
        let mut last = NO_NAME;
        for (to, &from) in last[..PN_PAD_NAME - 1].iter_mut().zip(name) {
            *to = from as c_char;
        }
        self.put(
            slot,
            Holder {
                owner,
                last,
                pressed: 0,
            },
        );
        Some(slot)
    }

    fn release(&mut self, owner: *const c_void) -> Option<usize> {
        let slot = self.of(owner)?;
        self.owner[slot] = std::ptr::null();
        self.pressed[slot] = 0;
        Some(slot)
    }

    /// The slot it went to, and the one it left.
    fn fill(&mut self, usable: u32, only: *const c_void) -> Option<(usize, usize)> {
        let read = |i: usize| usable >> i & 1 != 0;
        let to = (0..PN_PAD_PLAYERS).find(|&i| read(i) && self.free(i))?;
        let from = (0..PN_PAD_PLAYERS)
            .filter(|&i| !read(i) && !self.free(i) && (only.is_null() || self.owner[i] == only))
            // the last press; of equal ones the lowest slot
            .reduce(|best, i| {
                if self.pressed[i] > self.pressed[best] {
                    i
                } else {
                    best
                }
            })?;
        self.put(to, self.holder(from));
        self.put(from, NOBODY);
        Some((to, from))
    }

    fn back(
        &mut self,
        slot: usize,
        since: &mut [u64; PN_PAD_PLAYERS],
        now: u64,
        window: u64,
    ) -> Option<usize> {
        if !self.free(slot) || self.last[slot][0] == 0 {
            return None;
        }
        let from = (slot + 1..PN_PAD_PLAYERS).find(|&i| {
            !self.free(i)
                && text(&self.last[i]).eq(text(&self.last[slot]))
                && now.wrapping_sub(since[i]) < window
        })?;
        self.put(slot, self.holder(from));
        self.put(from, NOBODY);
        since[slot] = since[from];
        Some(from)
    }
}

/// The bytes of a C string, none for NULL.
///
/// # Safety
///
/// `name` must be NULL or a C string that stays as it is while the result is used.
unsafe fn bytes<'a>(name: *const c_char) -> &'a [u8] {
    if name.is_null() {
        return &[];
    }
    // SAFETY: the caller's contract above.
    unsafe { CStr::from_ptr(name) }.to_bytes()
}

/// The slot of a controller, -1 for none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_slot_of(slots: &PnPadSlots, owner: *const c_void) -> i32 {
    index(slots.of(owner))
}

/// Bit p: slot p is held.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_slot_mask(slots: &PnPadSlots) -> u32 {
    (0..PN_PAD_PLAYERS).fold(0, |m, i| m | u32::from(!slots.free(i)) << i)
}

/// Gives a controller a slot, or tells the one it has; -1 with every slot held.
///
/// # Safety
///
/// `name` must be NULL or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_slot_take(
    slots: &mut PnPadSlots,
    owner: *const c_void,
    name: *const c_char,
) -> i32 {
    // SAFETY: the caller's contract above.
    index(slots.take(owner, unsafe { bytes(name) }))
}

/// A controller went away: the slot it had, -1 for none. Its name stays there.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_slot_free(slots: &mut PnPadSlots, owner: *const c_void) -> i32 {
    index(slots.release(owner))
}

/// A button press of the controller at time `t` (any clock that only goes forward), which [`pn_hz_slot_fill`] picks by.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_slot_press(slots: &mut PnPadSlots, owner: *const c_void, t: u64) {
    if let Some(slot) = slots.of(owner) {
        slots.pressed[slot] = t.max(1);
    }
}

/// Makes a controller player 1 (the launcher's choice, PadOrder.java): it takes a slot if it has none, then trades it with player 1's
/// holder, names and press times included. 0, or -1 with every slot held; `moved_from` gets the slot the old holder went to, -1 for
/// none moved.
///
/// # Safety
///
/// `name` must be NULL or a C string, and `moved_from` must be NULL or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_slot_first(
    slots: &mut PnPadSlots,
    owner: *const c_void,
    name: *const c_char,
    moved_from: *mut i32,
) -> i32 {
    // SAFETY: the caller's contract above.
    let slot = slots.take(owner, unsafe { bytes(name) });
    let mut moved = -1;
    if let Some(slot @ 1..) = slot {
        if !slots.free(0) {
            moved = slot as i32;
        }
        slots.swap(0, slot);
    }
    if !moved_from.is_null() {
        // SAFETY: `moved_from` is non-null and writable per the contract; `write` avoids reading uninitialized memory.
        unsafe { moved_from.write(moved) };
    }
    if slot.is_some() { 0 } else { -1 }
}

/// A controller on a slot the game does not read (its bit in `usable` is 0) moves to the lowest free one it reads: `only` that
/// controller, or with NULL the one that pressed a button last, of equal ones the lowest. A Switch gives players in the order the
/// controllers connect; Android gives a slot as devices come and go (an Xbox controller paired during play was device 12 on player 2,
/// then device 13 on player 3, then device 12 went), and a two-player game (Orbitals) never reads player 3. The slot it went to, -1:
/// nothing moved; `from` gets the slot it left, -1 for none.
///
/// # Safety
///
/// `from` must be NULL or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_slot_fill(
    slots: &mut PnPadSlots,
    usable: u32,
    only: *const c_void,
    from: *mut i32,
) -> i32 {
    let moved = slots.fill(usable, only);
    if !from.is_null() {
        // SAFETY: `from` is non-null and writable per the contract; `write` avoids reading uninitialized memory.
        unsafe { from.write(index(moved.map(|(_, from)| from))) };
    }
    index(moved.map(|(to, _)| to))
}

/// The slot a controller just left ([`pn_hz_slot_free`]) goes to the controller with the same name on a higher slot that connected less
/// than `window` ago (`since`: when each slot's holder connected, on the caller's clock), as the same controller come back. Android lists
/// a Bluetooth controller again as a new device while the old one is still there (an Xbox controller: device 18 on player 2, device 19 on
/// player 3, then device 18 went), and its descriptor does not tell them apart: a controller without a unique id gets a new one while the
/// old device is listed. The slot it came from, -1 for none; `since` moves with it.
///
/// # Safety
///
/// `since` must point to `PN_PAD_PLAYERS` times that nothing else uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_slot_back(
    slots: &mut PnPadSlots,
    slot: i32,
    since: *mut u64,
    now: u64,
    window: u64,
) -> i32 {
    let slot = match usize::try_from(slot) {
        Ok(slot @ 0..PN_PAD_PLAYERS) => slot,
        _ => return -1,
    };
    // SAFETY: the caller's contract above.
    let since = unsafe { &mut *since.cast::<[u64; PN_PAD_PLAYERS]>() };
    index(slots.back(slot, since, now, window))
}

/// The holders of two slots trade places (either may be empty), with their names and press times.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_slot_swap(slots: &mut PnPadSlots, a: i32, b: i32) {
    let slot = |i: i32| usize::try_from(i).ok().filter(|&i| i < PN_PAD_PLAYERS);
    if let (Some(a), Some(b)) = (slot(a), slot(b)) {
        slots.swap(a, b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    const EMPTY: PnPadSlots = PnPadSlots {
        owner: [null(); PN_PAD_PLAYERS],
        last: [NO_NAME; PN_PAD_PLAYERS],
        pressed: [0; PN_PAD_PLAYERS],
    };

    fn pad(n: usize) -> *const c_void {
        std::ptr::without_provenance(n)
    }
    fn name(s: &PnPadSlots, slot: usize) -> String {
        String::from_utf8(text(&s.last[slot]).collect()).unwrap()
    }

    #[test]
    fn a_controller_that_comes_back_gets_its_player() {
        let mut s = EMPTY;
        assert_eq!(s.take(pad(1), b"Xbox"), Some(0));
        assert_eq!(s.take(pad(2), b"DualSense"), Some(1));
        assert_eq!(s.take(pad(1), b"Xbox"), Some(0), "it keeps its slot");
        assert_eq!(s.release(pad(2)), Some(1));
        assert_eq!(s.take(pad(3), b"Pro"), Some(2), "slot 1 stays kept");
        assert_eq!(s.take(pad(4), b"DualSense"), Some(1));
        assert_eq!(pn_hz_slot_mask(&s), 0b111);
    }

    #[test]
    fn slots_are_given_in_order() {
        let mut s = EMPTY;
        for i in 0..PN_PAD_PLAYERS {
            assert_eq!(s.take(pad(i + 1), b"Pro"), Some(i));
        }
        assert_eq!(s.take(pad(99), b"Pro"), None, "a ninth gets no player");
        s.release(pad(4));
        s.release(pad(1));
        assert_eq!(s.take(pad(50), b"8BitDo"), Some(0), "player 1 first");
        assert_eq!(s.take(pad(51), b"8BitDo"), Some(3), "then any free one");
        assert_eq!(s.take(null(), b"x"), None);
        assert_eq!(s.release(null()), None);
    }

    #[test]
    fn a_name_is_cut_to_its_place() {
        let mut s = EMPTY;
        s.take(pad(1), &[b'a'; 200]);
        assert_eq!(name(&s, 0), "a".repeat(PN_PAD_NAME - 1));
        // a name that fits exactly is found again, one that was cut is not (as before)
        s.release(pad(1));
        s.take(pad(2), b"b");
        s.take(pad(3), &[b'c'; PN_PAD_NAME - 1]);
        s.release(pad(3));
        assert_eq!(s.take(pad(4), &[b'c'; PN_PAD_NAME - 1]), Some(1));
        s.release(pad(4));
        assert_eq!(s.take(pad(5), &[b'c'; PN_PAD_NAME]), Some(2));
    }

    #[test]
    fn the_first_controller_trades_places() {
        let mut s = EMPTY;
        s.take(pad(1), b"system");
        s.take(pad(2), b"GameSir");
        let mut moved = 9;
        // SAFETY: C string literals and valid out pointer.
        unsafe {
            assert_eq!(
                pn_hz_slot_first(&mut s, pad(2), c"GameSir".as_ptr(), &raw mut moved),
                0
            );
            assert_eq!(
                (moved, name(&s, 0).as_str(), name(&s, 1).as_str()),
                (1, "GameSir", "system")
            );
            assert_eq!(pn_hz_slot_first(&mut s, pad(2), null(), &raw mut moved), 0);
            assert_eq!(moved, -1, "player 1 already");
            s.release(pad(2));
            assert_eq!(pn_hz_slot_first(&mut s, pad(1), null(), &raw mut moved), 0);
            assert_eq!((moved, s.of(pad(1))), (-1, Some(0)), "nobody was there");
            assert_eq!(
                pn_hz_slot_first(&mut s, null(), null(), std::ptr::null_mut()),
                -1
            );
        }
    }

    #[test]
    fn the_last_press_moves_to_a_player_the_game_reads() {
        let mut s = EMPTY;
        for (i, n) in [b"a", b"b", b"c", b"d"].into_iter().enumerate() {
            s.take(pad(i + 1), n);
        }
        s.release(pad(2));
        assert_eq!(s.fill(0b1111, null()), None, "the game reads them all");
        assert_eq!(s.fill(0b11, pad(1)), None, "only that one");
        pn_hz_slot_press(&mut s, pad(4), 0);
        assert_eq!(s.pressed[3], 1, "a press at 0 is a press");
        assert_eq!(s.fill(0b11, null()), Some((1, 3)));
        assert_eq!((name(&s, 1).as_str(), name(&s, 3).as_str()), ("d", ""));
        s.release(pad(1));
        assert_eq!(
            s.fill(0b1, null()),
            Some((0, 1)),
            "pressed later than slot 2"
        );
        s.release(pad(4));
        assert_eq!(s.fill(0b1, null()), Some((0, 2)));
    }

    #[test]
    fn a_device_listed_again_takes_its_player_back() {
        let mut s = EMPTY;
        let mut since = [0; PN_PAD_PLAYERS];
        s.take(pad(1), b"Odin");
        s.take(pad(18), b"Xbox");
        s.take(pad(19), b"Xbox");
        since[2] = 150;
        assert_eq!(s.back(1, &mut since, 200, 3000), None, "still held");
        s.release(pad(18));
        assert_eq!(
            s.back(1, &mut since, 3150, 3000),
            None,
            "connected long before"
        );
        assert_eq!(s.back(1, &mut since, 3149, 3000), Some(2));
        assert_eq!(
            (s.of(pad(19)), since[1], name(&s, 2).as_str()),
            (Some(1), 150, "")
        );
        s.release(pad(1));
        assert_eq!(s.back(0, &mut since, 200, 3000), None, "another name");
        // SAFETY: since holds PN_PAD_PLAYERS times.
        unsafe {
            assert_eq!(pn_hz_slot_back(&mut s, -1, since.as_mut_ptr(), 0, 1), -1);
            assert_eq!(pn_hz_slot_back(&mut s, 8, since.as_mut_ptr(), 0, 1), -1);
        }
    }

    #[test]
    fn two_players_swap() {
        let mut s = EMPTY;
        s.take(pad(1), b"Odin");
        s.take(pad(2), b"Xbox");
        pn_hz_slot_press(&mut s, pad(2), 9);
        pn_hz_slot_swap(&mut s, 0, 1);
        assert_eq!((s.of(pad(2)), s.pressed[0], s.pressed[1]), (Some(0), 9, 0));
        pn_hz_slot_swap(&mut s, 1, 3);
        assert_eq!((s.of(pad(1)), name(&s, 1).as_str()), (Some(3), ""));
        let before = s;
        for (a, b) in [(-1, 0), (0, 8), (2, 2)] {
            pn_hz_slot_swap(&mut s, a, b);
        }
        assert_eq!(s, before);
    }
}
