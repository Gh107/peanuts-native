// SPDX-License-Identifier: GPL-3.0-only
//! nn::ngc::ProfanityFilter. Its word list is in a system data save the host does not have, and a single player's text is visible to nobody
//! else: nothing is ever profanity and nothing is masked.
//!
//! The class is polymorphic, and games call it through its vtable too: Monster Hunter Rise checks the hunter's name with slot 8,
//! MaskProfanityWordsInText(int *, char16_t *, uint32_t) (main+0x6bca160), which jumped into the heap while the constructor left the object as it
//! was. So an object gets a vtable of the host's.

use super::super::guest_sym;
use super::super::offline::{no_profanity, none_2nd, nothing, succeed};
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null;
use std::sync::OnceLock;

type Address = *const c_void;

unsafe extern "C" {
    /// `loader.c`: the guest module an address lies in, null for none.
    fn module_of(address: Address) -> *const c_char;
}

/// Offset to top, type info, then at most this many slots.
const SLOTS: usize = 40;

/// The class's methods that answer something, and the host's version of each; the others answer 0.
fn methods() -> [(&'static CStr, Address); 9] {
    let none = nothing as Address;
    let check = no_profanity as Address;
    let mask = none_2nd::<c_int, 0> as Address;
    [
        (c"_ZN2nn3ngc15ProfanityFilterD1Ev", none),
        (c"_ZN2nn3ngc15ProfanityFilterD0Ev", none),
        (c"_ZN2nn3ngc15ProfanityFilter8FinalizeEv", none),
        (
            c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKcm",
            check,
        ),
        (
            c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKDsm",
            check,
        ),
        (
            c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKtm",
            check,
        ),
        (
            c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPcj",
            mask,
        ),
        (
            c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPDsj",
            mask,
        ),
        (
            c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPtj",
            mask,
        ),
    ]
}

/// Each slot of the SDK's table (`_ZTVN2nn3ngc15ProfanityFilterE`) matched by address with the class's methods.
fn build() -> Option<[usize; SLOTS + 2]> {
    // SAFETY: a name.
    let sdk = unsafe { guest_sym(c"_ZTVN2nn3ngc15ProfanityFilterE".as_ptr()) }.cast::<usize>();
    if sdk.is_null() {
        log(format_args!(
            "[RED] ProfanityFilter: the SDK has no vtable symbol; objects keep none"
        ));
        return None;
    }
    // SAFETY: the SDK's table, which is read no further than its first value that is no function.
    let entry = |at: usize| unsafe { sdk.add(at).read() };
    // SAFETY: any address may be asked about.
    let module = |at: usize| unsafe { module_of(at as Address) };
    // SAFETY: a name each.
    let known = methods().map(|(name, host)| (unsafe { guest_sym(name.as_ptr()) } as usize, host));
    let own = module(sdk as usize);
    let mut table = [0; SLOTS + 2];
    table[0] = entry(0);
    table[1] = entry(1);
    let (mut n, mut named) = (0, 0);
    // A slot holds SDK code, or the host's version where the loader bound it by name to a forced take-over (Initialize, GetContentVersion,
    // CheckProfanityWords): those stay. The table ends at the first value that is neither (Monster Hunter Rise's SDK: 9 slots, then a 1).
    while n < SLOTS {
        let slot = entry(2 + n);
        if slot < 0x10000 {
            break;
        }
        let of = module(slot);
        table[2 + n] = if of != own {
            if !of.is_null() {
                break; // another guest module: not this class's table
            }
            slot
        } else if let Some((_, host)) = known.iter().find(|(sdk, _)| *sdk != 0 && *sdk == slot) {
            named += 1;
            *host as usize
        } else {
            succeed as Address as usize
        };
        n += 1;
    }
    log(format_args!(
        "ngc: ProfanityFilter host vtable of {n} slots ({named} matched to the class's methods)"
    ));
    Some(table)
}

/// The constructor builds no word list and gives the object the host's vtable.
pub unsafe extern "C" fn construct(filter: *mut Address) {
    static TABLE: OnceLock<Option<[usize; SLOTS + 2]>> = OnceLock::new();
    let table = TABLE
        .get_or_init(build)
        .as_ref()
        .map_or(null(), |t| &raw const t[2]);
    if !table.is_null() && !filter.is_null() {
        // SAFETY: the game's object, whose first word is its vtable; it may lie at any address.
        unsafe { filter.write_unaligned(table.cast()) };
    }
}

/// The version of the word list. A Switch always has one, so it is never 0, and games read 0 as "no filter": STORY OF SEASONS: Grand Bazaar
/// refused every name the player typed (main+0x2bd13bc: version 0, the name check reports a failure, "That name cannot be used", issue 292).
/// The host's empty list is version 1.
pub extern "C" fn version() -> u32 {
    1
}
