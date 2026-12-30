// SPDX-License-Identifier: GPL-3.0-only
//! nn::aoc: the add-on content (DLC) a game owns, by the rules of [`crate::add_on`]. "Add-on content" in
//! `peanuts-docs/reference/services.md` has the story.

use super::super::{Applet, Text};
use crate::add_on::{
    PN_ADD_ON_MAX, PnAddOns, pn_hz_add_on_entry, pn_hz_add_on_keep, pn_hz_add_on_list,
};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CString, OsStr, c_int};
use std::os::unix::ffi::OsStrExt;
use std::sync::OnceLock;

unsafe extern "C" {
    /// `hle_fs.c`: the index's `DM_AOC_DIR` entry is there and opens (a [RED] line when it does not).
    fn dm_aoc_usable(index: c_int) -> c_int;
}

extern "C" fn usable(index: c_int) -> c_int {
    // SAFETY: any index may be asked about.
    unsafe { dm_aoc_usable(index) }
}

/// The indices a game has, fixed at the first query: the entries of `DM_AOC_DIR` (`<index>/`, `<index>.img`, `<index>.nup`), which the
/// packing script and the launcher make only of the player's own DLC. Without the folder there are none (on a Switch 2 Mario 1.2.1 uses it to
/// tell whether the upgrade pack is owned).
///
/// Only add-on content that can be read is owned: reported as owned, the game mounts one that cannot (a .nup without that add-on, a cut-off
/// image, a link to nothing) and the run stopped there (Forgejo #30).
fn owned() -> &'static PnAddOns {
    static OWNED: OnceLock<PnAddOns> = OnceLock::new();
    OWNED.get_or_init(|| {
        let mut list = PnAddOns {
            count: 0,
            index: [0; PN_ADD_ON_MAX],
        };
        let mut why = c"no DM_AOC_DIR";
        if env_store::add_ons_owned().is_some_and(|v| v == c"0") {
            why = c"DM_AOC_OWNED=0";
        } else if let Some(dir) = env_store::add_on_dir().filter(|d| !d.is_empty()) {
            why = dir;
            let entries = std::fs::read_dir(OsStr::from_bytes(dir.to_bytes()));
            for entry in entries.into_iter().flatten().flatten() {
                if let Ok(name) = CString::new(entry.file_name().as_bytes()) {
                    // SAFETY: a C string.
                    unsafe { pn_hz_add_on_entry(&mut list, name.as_ptr()) };
                }
            }
            pn_hz_add_on_keep(&mut list, usable);
        }
        log(format_args!(
            "aoc: reporting {} add-on contents {{{}}} ({})",
            list.count,
            list.text(),
            Text(why.as_ptr())
        ));
        list
    })
}

pub extern "C" fn count() -> c_int {
    owned().count
}

/// How many it wrote of the list from place `from` on.
pub unsafe extern "C" fn list(out: *mut c_int, from: c_int, most: c_int) -> c_int {
    // SAFETY: the game's room for `most`.
    unsafe { pn_hz_add_on_list(owned(), out, from, most) }
}

/// The "add-on content lost" screen is an applet: logged only.
pub extern "C" fn show_lost(_index: usize, n: c_int) {
    let _applet = Applet::enter(c"error");
    log(format_args!(
        "aoc::ShowAddOnContentLostError ({n} entries) (cut)"
    ));
}
