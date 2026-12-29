// SPDX-License-Identifier: GPL-3.0-only
//! The size of the guest block's alias region (`hle_svc.c` `mem_init_once`), and where an old SDK keeps the bounds of its stack
//! region.
//!
//! Horizon gives a process with a 39-bit address space a 64 GB alias region, and games size their own reservations for it
//! (Monolith's 60 GB malloc region, the nu:: engine's 62 GB one, Snowdrop's three 4 GB ranges). The host gives a game whose
//! profile states that type (`address_space` 39, the NPDM's) the same size, reserved without commit. Only address space grows:
//! the application pool still bounds what is mapped ([`crate::app_pool`]), and the heap region stays as the profile has it. A
//! profile without the key keeps its `mem_alias`. iOS keeps the profile's size, since one reservation there is at most about
//! 6 GB. `DM_ALIAS_SIZE` sets the size for one run over both, on every platform.

use std::ffi::{CStr, c_char, c_void};

/// Check the guest range against a region without forming either end address.
/// A zero-length range may start exactly at the region's end.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_region_contains(base: u64, capacity: u64, addr: u64, size: u64) -> bool {
    addr >= base && size <= capacity && addr - base <= capacity - size
}

/// Common MapMemory and UnmapMemory checks, in Horizon result order.
/// The guest page is 4 KiB even when the host uses larger pages.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_map_arguments(
    dst: u64,
    src: u64,
    size: u64,
    stack: u64,
    capacity: u64,
) -> u32 {
    if (dst | src) & 0xfff != 0 {
        return 0xcc01; // InvalidAddress
    }
    if size == 0 || size & 0xfff != 0 {
        return 0xca01; // InvalidSize
    }
    if src.checked_add(size).is_none() || dst.checked_add(size).is_none() {
        return 0xd401; // InvalidCurrentMemory
    }
    if !pn_mem_region_contains(stack, capacity, dst, size) {
        return 0xdc01; // InvalidMemoryRegion
    }
    0
}

/// Horizon's alias region in a 39-bit address space.
const SWITCH_ALIAS_39: u64 = 64 << 30;
/// The least `DM_ALIAS_SIZE` can ask for.
const ALIAS_MIN: u64 = 256 << 20;

/// Where the alias region's size comes from.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnGuestAliasFrom {
    Profile = 0,
    Switch = 1,
    Env = 2,
    /// `DM_ALIAS_SIZE` is not a size the host can use: under 256 MB, or not in whole host pages. The host stops.
    BadEnv = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnGuestAlias {
    /// The alias region's size.
    pub alias: u64,
    /// The block's: the profile's `mem_reserve`, grown or shrunk with the alias region.
    pub reserve: u64,
    pub from: PnGuestAliasFrom,
}

/// The number at the start of `text`, as C's `strtoull` reads it in base 0; 0 without one, the largest when it does not fit.
fn number(text: &[u8]) -> u64 {
    let blank = |c: &u8| matches!(c, b' ' | b'\t'..=b'\r');
    let text = &text[text.iter().take_while(|c| blank(c)).count()..];
    let text = text.strip_prefix(b"+").unwrap_or(text);
    let (base, digits) = match text {
        [b'0', b'x' | b'X', hex @ ..] => (16, hex),
        [b'0', ..] => (8, text),
        _ => (10, text),
    };
    digits
        .iter()
        .map_while(|&c| char::from(c).to_digit(base))
        .try_fold(0_u64, |n, digit| {
            n.checked_mul(base.into())?.checked_add(digit.into())
        })
        .unwrap_or(u64::MAX)
}

/// The alias region's size and the block's. `reserve` and `profile_alias`: the profile's `mem_reserve` and `mem_alias`.
/// `as_bits`: its `address_space`, 0 when not stated. `ios`: the platform keeps the profile's size. `env`: `DM_ALIAS_SIZE`,
/// null or empty when not set. `page`: the host's page size.
///
/// # Safety
/// `env` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_guest_alias(
    reserve: u64,
    profile_alias: u64,
    as_bits: u32,
    ios: bool,
    env: *const c_char,
    page: u64,
) -> PnGuestAlias {
    // SAFETY: the caller passes null or a C string.
    let env = (!env.is_null()).then(|| unsafe { CStr::from_ptr(env) }.to_bytes());
    let (alias, from) = match env {
        Some(env) if !env.is_empty() => match number(env) {
            size if size < ALIAS_MIN || size & page.wrapping_sub(1) != 0 => {
                (profile_alias, PnGuestAliasFrom::BadEnv)
            }
            size => (size, PnGuestAliasFrom::Env),
        },
        _ if !ios && as_bits == 39 && profile_alias < SWITCH_ALIAS_39 => {
            (SWITCH_ALIAS_39, PnGuestAliasFrom::Switch)
        }
        _ => (profile_alias, PnGuestAliasFrom::Profile),
    };
    PnGuestAlias {
        alias,
        reserve: reserve.wrapping_sub(profile_alias).wrapping_add(alias),
        from,
    }
}

/// SDK 0.12.17 makes its stack allocator at the resource manager + 0x40 in `nnosInitialize`: the bounds, in pages, are
/// `[0x8000000, 0x80000000)` with four guard pages added to the end, then the four. Its four words when `resource`, the
/// resource manager, holds just that in the writable data `[data_off, key_page_off)` of the module at `base`; null otherwise.
///
/// # Safety
/// `base` must be the start of a module whose bytes `[data_off, key_page_off)` can be read. `resource` may be any address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_legacy_stack(
    base: *mut u8,
    data_off: usize,
    key_page_off: usize,
    resource: *const c_void,
) -> *mut u64 {
    const ALLOCATOR: usize = 0x40;
    const END: usize = ALLOCATOR + 4 * size_of::<u64>();
    let found = resource
        .addr()
        .checked_sub(base.addr())
        .filter(|_| resource.cast::<u64>().is_aligned())
        .filter(|&off| off >= data_off && key_page_off.checked_sub(off) >= Some(END));
    let Some(off) = found else {
        return std::ptr::null_mut();
    };
    // SAFETY: the four words lie in the module's data, which the caller lets us read, at an aligned address.
    let (words, [_, start, end, guard]) = unsafe {
        let words = base.add(off + ALLOCATOR).cast::<u64>();
        (words, words.cast::<[u64; 4]>().read())
    };
    if (start, end, guard) == (0x8000, 0x8_0004, 4) {
        words
    } else {
        std::ptr::null_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_edges_do_not_wrap() {
        assert!(pn_mem_region_contains(8, 4, 8, 4));
        assert!(pn_mem_region_contains(8, 4, 12, 0));
        assert!(!pn_mem_region_contains(8, 4, 7, 1));
        assert!(!pn_mem_region_contains(8, 4, 9, 4));
        assert!(!pn_mem_region_contains(8, 4, 8, u64::MAX));
        assert!(pn_mem_region_contains(u64::MAX - 3, 4, u64::MAX, 1));
        assert!(!pn_mem_region_contains(u64::MAX - 3, 4, 0, 1));
    }

    #[test]
    fn map_errors_precede_stack_membership() {
        let check = |dst, src, size| pn_mem_map_arguments(dst, src, size, 0x5000, 0x2000);
        let last_page = u64::MAX - 0xfff;
        assert_eq!(check(1, 0, 0), 0xcc01);
        assert_eq!(check(0, 1, 1), 0xcc01);
        assert_eq!(check(0, 0, 0), 0xca01);
        assert_eq!(check(0, last_page, 0x1001), 0xca01);
        assert_eq!(check(0, last_page, 0x1000), 0xd401);
        assert_eq!(check(last_page, 0, 0x1000), 0xd401);
        assert_eq!(check(0x4000, 0, 0x1000), 0xdc01);
        assert_eq!(check(0x6000, 0, 0x2000), 0xdc01);
        assert_eq!(check(0x5000, 0, 0x2000), 0);
        assert_eq!(check(0x6000, 0x1000, 0x1000), 0);
    }
    use PnGuestAliasFrom as From;

    const GB: u64 = 1 << 30;
    const PAGE: u64 = 0x4000;
    /// A 5 GB block with a 4.38 GB alias region.
    const PROFILE: (u64, u64) = (0x1_4000_0000, 0x1_1800_0000);

    fn ask((reserve, alias): (u64, u64), bits: u32, ios: bool, env: Option<&CStr>) -> PnGuestAlias {
        let env = env.map_or(std::ptr::null(), CStr::as_ptr);
        // SAFETY: null or a C string.
        let got = unsafe { pn_mem_guest_alias(reserve, alias, bits, ios, env, PAGE) };
        assert_eq!(
            got.reserve - got.alias,
            reserve - alias,
            "the other regions stay"
        );
        got
    }

    #[test]
    fn the_switchs_region_for_a_39_bit_game() {
        let got = ask(PROFILE, 39, false, None);
        assert_eq!(
            (got.alias, got.reserve, got.from),
            (64 * GB, 0x10_2800_0000, From::Switch)
        );
        for (profile, bits, ios) in [
            (PROFILE, 0, false),
            (PROFILE, 36, false),
            (PROFILE, 39, true),
            ((0x10_2800_0000, 64 * GB), 39, false),
            ((0x10_3000_0000, 0x10_0800_0000), 39, false),
        ] {
            let got = ask(profile, bits, ios, Some(c""));
            assert_eq!(
                (got.reserve, got.alias, got.from),
                (profile.0, profile.1, From::Profile)
            );
        }
    }

    #[test]
    fn dm_alias_size_wins_for_one_run() {
        for (bits, ios) in [(0, false), (39, false), (39, true)] {
            let got = ask(PROFILE, bits, ios, Some(c"0x1000000000"));
            assert_eq!((got.alias, got.from), (64 * GB, From::Env));
        }
        let got = ask(PROFILE, 39, false, Some(c"0x118000000"));
        assert_eq!(
            (got.alias, got.reserve, got.from),
            (PROFILE.1, PROFILE.0, From::Env)
        );
        for bad in [c"0", c"x", c"0xfffc000", c"0x10001000", c"-0x10000000"] {
            assert_eq!(
                ask(PROFILE, 39, false, Some(bad)).from,
                From::BadEnv,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn numbers_as_c_reads_them() {
        for (text, want) in [
            ("", 0),
            ("x", 0),
            ("0", 0),
            ("0x", 0),
            ("0xg", 0),
            ("08", 0),
            ("017", 15),
            ("0x1F", 31),
            ("0Xff", 255),
            (" \t\n+12 GB", 12),
            ("+ 1", 0),
            ("18446744073709551615", u64::MAX),
            ("18446744073709551616", u64::MAX),
            ("0x1ffffffffffffffff", u64::MAX),
        ] {
            assert_eq!(number(text.as_bytes()), want, "{text:?}");
        }
    }

    #[test]
    fn an_old_sdks_stack_bounds() {
        let mut image = [0_u64; 14];
        image[11..].copy_from_slice(&[0x8000, 0x8_0004, 4]);
        let base = image.as_mut_ptr().cast::<u8>();
        let at = |key: usize, resource: *const u8| {
            // SAFETY: both offsets lie in the image.
            unsafe { pn_mem_legacy_stack(base, 16, key, resource.cast()) }
        };
        let manager = base.wrapping_add(16).cast_const();
        assert_eq!(at(112, manager), base.wrapping_add(80).cast::<u64>());
        assert!(at(104, manager).is_null(), "the last word is past the data");
        assert!(at(112, std::ptr::null()).is_null());
        assert!(
            at(112, manager.wrapping_sub(8)).is_null(),
            "before the data"
        );
        assert!(
            at(112, manager.wrapping_add(1)).is_null(),
            "not a word's address"
        );
        assert!(at(112, manager.wrapping_add(200)).is_null(), "past it");
        for i in 11..14 {
            // SAFETY: in the image, which nothing else uses here.
            unsafe { *base.cast::<u64>().add(i) += 1 };
            assert!(at(112, manager).is_null(), "word {i}");
            // SAFETY: as above.
            unsafe { *base.cast::<u64>().add(i) -= 1 };
        }
    }
}
