// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_misc.c.
//! The add-on content (DLC) a game is told it has (`hle_misc.c` `aoc_load`): which entries of `DM_AOC_DIR` name one, their order,
//! and the part of the list a game asks for. Reading the folder, the two switches, whether an entry opens (`hle_fs.c`) and the log
//! stay in C.
//!
//! "Add-on content" in `peanuts-docs/reference/services.md` has the story.

use std::ffi::{CStr, c_char, c_int};

/// The highest index taken, and so the most there can be.
pub const PN_ADD_ON_MAX: usize = 2000;

/// The indices a game has, each once and ascending. Zeroed at first.
#[repr(C)]
pub struct PnAddOns {
    pub count: c_int,
    pub index: [c_int; PN_ADD_ON_MAX],
}

/// The index an entry of the folder names: a RomFS folder `<index>`, an image `<index>.img`, or a container `<index>.nup` or
/// `<index>.nsp`.
fn index_of(name: &[u8]) -> Option<c_int> {
    let digits = name.iter().take_while(|c| c.is_ascii_digit()).count();
    let (number, kind) = name.split_at(digits);
    if number.first().is_none_or(|&c| c == b'0')
        || !matches!(kind, b"" | b".img" | b".nup" | b".nsp")
    {
        return None;
    }
    let index = std::str::from_utf8(number).ok()?.parse().ok()?;
    (index as usize <= PN_ADD_ON_MAX).then_some(index)
}

impl PnAddOns {
    fn taken(&self) -> &[c_int] {
        let n = usize::try_from(self.count).unwrap_or(0);
        &self.index[..n.min(PN_ADD_ON_MAX)]
    }

    /// One DLC as a folder and as an image counts once, so the list always has room.
    fn add(&mut self, index: c_int) {
        let n = self.taken().len();
        if let Err(at) = self.taken().binary_search(&index)
            && n < PN_ADD_ON_MAX
        {
            self.index.copy_within(at..n, at + 1);
            self.index[at] = index;
            self.count = n as c_int + 1;
        }
    }

    fn keep(&mut self, mut opens: impl FnMut(c_int) -> bool) {
        let mut kept = 0;
        for i in 0..self.taken().len() {
            let index = self.index[i];
            if opens(index) {
                self.index[kept] = index;
                kept += 1;
            }
        }
        self.count = kept as c_int;
    }

    fn part(&self, from: c_int, most: c_int) -> &[c_int] {
        let rest = self.taken().get(from.max(0) as usize..).unwrap_or(&[]);
        &rest[..rest.len().min(most.max(0) as usize)]
    }
}

/// An entry of the folder: its index joins the list if it names one.
///
/// # Safety
/// `name` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_add_on_entry(list: &mut PnAddOns, name: *const c_char) {
    // SAFETY: a string per contract.
    if let Some(index) = index_of(unsafe { CStr::from_ptr(name) }.to_bytes()) {
        list.add(index);
    }
}

/// Leaves out each index for which `opens` answers 0. It is asked once for each, in order.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_add_on_keep(
    list: &mut PnAddOns,
    opens: extern "C" fn(index: c_int) -> c_int,
) {
    list.keep(|index| opens(index) != 0);
}

/// `nn::aoc::ListAddOnContent`: at most `most` indices from place `from` on; how many it wrote.
///
/// # Safety
/// `out` must be writable for `most` indices; it is not touched when there are none to write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_add_on_list(
    list: &PnAddOns,
    out: *mut c_int,
    from: c_int,
    most: c_int,
) -> c_int {
    let part = list.part(from, most);
    if !part.is_empty() {
        // SAFETY: room for `most`, which the part is no longer than. A game's array may overlap nothing of the host's.
        unsafe { out.copy_from_nonoverlapping(part.as_ptr(), part.len()) };
    }
    part.len() as c_int
}

/// The list for the log, "1,2,5", cut off to fit `cap` bytes with its 0.
///
/// # Safety
/// `out` must be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_add_on_text(list: &PnAddOns, out: *mut c_char, cap: usize) {
    if cap == 0 {
        return;
    }
    let text = list
        .taken()
        .iter()
        .map(c_int::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let n = text.len().min(cap - 1);
    // SAFETY: `cap` bytes per contract, and n + 1 of them are written.
    unsafe {
        out.cast::<u8>().copy_from_nonoverlapping(text.as_ptr(), n);
        out.add(n).write(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&CStr]) -> Box<PnAddOns> {
        let mut l = Box::new(PnAddOns {
            count: 0,
            index: [0; PN_ADD_ON_MAX],
        });
        for n in names {
            // SAFETY: a string.
            unsafe { pn_hz_add_on_entry(&mut l, n.as_ptr()) };
        }
        l
    }

    #[test]
    fn only_a_plain_index_with_a_known_ending_is_an_add_on() {
        let l = list(&[
            c"12",
            c"3.img",
            c"4.nup",
            c"5.nsp",
            c"2000",
            c"2001",
            c"0",
            c"07",
            c"-1",
            c"+6",
            c" 8",
            c"9.txt",
            c"9.img.bak",
            c"10x",
            c".",
            c"..",
            c"",
            c"notes.txt",
            c"99999999999999999999",
            c"4294967297",
            c"11.IMG",
        ]);
        assert_eq!(l.taken(), [3, 4, 5, 12, 2000]);
    }

    #[test]
    fn a_folder_and_its_image_are_one_add_on() {
        assert_eq!(
            list(&[c"7", c"2.img", c"7.nup", c"2", c"1"]).taken(),
            [1, 2, 7]
        );
    }

    #[test]
    fn every_index_has_room_however_often_it_is_named() {
        let mut l = list(&[]);
        for ending in ["", ".img", ".nup", ".nsp"] {
            for i in (1..=PN_ADD_ON_MAX).rev() {
                let name = std::ffi::CString::new(format!("{i}{ending}")).unwrap();
                // SAFETY: a string.
                unsafe { pn_hz_add_on_entry(&mut l, name.as_ptr()) };
            }
        }
        assert!(l.taken().iter().copied().eq(1..=PN_ADD_ON_MAX as c_int));
    }

    #[test]
    fn one_that_does_not_open_is_left_out() {
        extern "C" fn not_two(index: c_int) -> c_int {
            c_int::from(index != 2)
        }
        let mut l = list(&[c"1", c"2.nup", c"3.img"]);
        pn_hz_add_on_keep(&mut l, not_two);
        assert_eq!(l.taken(), [1, 3]);
    }

    #[test]
    fn a_game_gets_the_part_it_asks_for() {
        let l = list(&[c"1", c"2", c"5", c"9"]);
        let ask = |from, most: c_int| {
            let mut out = [-1; 6];
            // SAFETY: six indices, and no call asks for more.
            let n = unsafe { pn_hz_add_on_list(&l, out.as_mut_ptr(), from, most) };
            assert!(out[n as usize..].iter().all(|&i| i == -1));
            out[..n as usize].to_vec()
        };
        assert_eq!(ask(0, 6), [1, 2, 5, 9]);
        assert_eq!(ask(1, 2), [2, 5]);
        assert_eq!(ask(-3, 1), [1]);
        assert!(
            ask(4, 6).is_empty()
                && ask(0, 0).is_empty()
                && ask(0, -1).is_empty()
                && ask(c_int::MAX, 6).is_empty()
        );
    }

    #[test]
    fn the_log_line_is_cut_to_its_room() {
        let l = list(&[c"10", c"2"]);
        let text = |l: &PnAddOns, cap| {
            let mut out = [0x7f; 8];
            // SAFETY: eight bytes, and no call says more.
            unsafe {
                pn_hz_add_on_text(l, out.as_mut_ptr(), cap);
                CStr::from_ptr(out.as_ptr()).to_str().unwrap().to_owned()
            }
        };
        assert_eq!(text(&l, 8), "2,10");
        assert_eq!(text(&l, 3), "2,");
        assert_eq!(text(&list(&[]), 1), "");
    }
}
