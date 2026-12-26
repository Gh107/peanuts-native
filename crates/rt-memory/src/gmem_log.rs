// SPDX-License-Identifier: GPL-3.0-only
//! The raw global memory write log (`dmsh_abi.h` `DMSH_KIND_GMEM_LOG`): where a draw's or dispatch's stores went whose addresses
//! only the GPU knows. The modules write it, `vka_tex.c` `gml_poll` reads it once the submission is done.
//!
//! It has two formats, and a log is read in the one of the shader library that plays:
//!
//! - The bitmap, this host's: bit `i % 32` of word `i / 32` is set when a store or atomic went through table entry `i`.
//! - The set of pages, an older ABI's (`vka_abi_compat.h` `VKA_ABI_LOG_PAGES`): word 0 is set when a page found no free slot,
//!   then come [`PAGE_SLOTS`] slots, each 0 (empty) or a guest page (`address >> 12`) that was written. The modules probe 8
//!   slots from the page's hash with a compare-and-swap (Ryujinx `GlobalToStorage` before a319e773).

use std::ffi::{c_int, c_void};

/// The global memory table's entries, `DMSH_GMEM_MAP_ENTRIES`.
const ENTRIES: usize = 8192;
/// The old `DMSH_GMEM_LOG_LOG2` (`GlobalToStorage.GmemLogLog2`), 10.
const PAGE_SLOTS: usize = 1 << 10;
const BITMAP_WORDS: usize = ENTRIES / 32;
const PAGES_WORDS: usize = 1 + PAGE_SLOTS;

/// The larger format's bytes: each log's buffer has room for either and is bound at its own format's size.
pub const PN_MEM_GMEM_LOG_MAX_BYTES: usize = 4100;
const _: () = assert!(
    PN_MEM_GMEM_LOG_MAX_BYTES == PAGES_WORDS * 4 && PN_MEM_GMEM_LOG_MAX_BYTES > BITMAP_WORDS * 4
);

/// What is called for each table entry, and for each page's address.
pub type PnMemGmemLogEntry = unsafe extern "C" fn(arg: *mut c_void, entry: c_int);
pub type PnMemGmemLogPage = unsafe extern "C" fn(arg: *mut c_void, address: u64);

fn words(pages: bool) -> usize {
    if pages { PAGES_WORDS } else { BITMAP_WORDS }
}

/// The entries a bitmap names, in order. Entry 0, the empty one, is never a pool.
fn entries(log: &[u32]) -> impl Iterator<Item = usize> {
    log.iter()
        .enumerate()
        .flat_map(|(at, &word)| {
            let rest = |&bits: &u32| Some(bits & (bits - 1)).filter(|&bits| bits != 0);
            std::iter::successors((word != 0).then_some(word), rest)
                .map(move |bits| at * 32 + bits.trailing_zeros() as usize)
        })
        .filter(|&entry| entry != 0)
}

/// The guest pages in a set's slots, in order, by address.
fn pages(log: &[u32]) -> impl Iterator<Item = u64> {
    let slots = log[1..].iter().filter(|&&page| page != 0);
    slots.map(|&page| u64::from(page) << 12)
}

/// The bytes a log is bound with; `pages` = it is a set of pages, else a bitmap.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_gmem_log_bytes(pages: bool) -> u32 {
    (words(pages) * 4) as u32
}

/// Reads a done log: `entry(arg, i)` for each table entry `i` >= 1 of a bitmap, `page(arg, address)` for each 4 KiB guest page of
/// a set. True when the set ran out of slots, so some stores are not in it.
///
/// # Safety
/// `log` must point to [`pn_mem_gmem_log_bytes`] readable bytes, aligned for a `uint32_t`, that nothing writes meanwhile; `entry`
/// and `page` must be good to call with `arg`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gmem_log_walk(
    log: *const u32,
    pages: bool,
    entry: PnMemGmemLogEntry,
    page: PnMemGmemLogPage,
    arg: *mut c_void,
) -> bool {
    // SAFETY: the caller's contract above.
    let log = unsafe { std::slice::from_raw_parts(log, words(pages)) };
    if pages {
        // SAFETY: the caller's contract above.
        self::pages(log).for_each(|address| unsafe { page(arg, address) });
        return log[0] != 0;
    }
    // SAFETY: the caller's contract above.
    entries(log).for_each(|i| unsafe { entry(arg, i as c_int) });
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store as the modules log it in a bitmap.
    fn store_entry(log: &mut [u32], entry: usize) {
        log[entry / 32] |= 1 << (entry % 32);
    }

    /// A store as the older ABI's modules log it in a set.
    fn store_page(log: &mut [u32], address: u64) {
        let page = (address >> 12) as u32;
        let hash = page.wrapping_mul(0x9e37_79b1) >> (32 - PAGE_SLOTS.ilog2());
        for probe in 0..8 {
            let slot = &mut log[1 + (hash as usize + probe) % PAGE_SLOTS];
            if *slot == 0 || *slot == page {
                *slot = page;
                return;
            }
        }
        log[0] = 1;
    }

    /// What a walk finds: the entries, the pages, and whether the set ran out of slots.
    fn walk(log: &[u32], pages: bool) -> (Vec<c_int>, Vec<u64>, bool) {
        type Seen = (Vec<c_int>, Vec<u64>);
        unsafe extern "C" fn entry(arg: *mut c_void, entry: c_int) {
            // SAFETY: walk's own Seen.
            unsafe { (*arg.cast::<Seen>()).0.push(entry) };
        }
        unsafe extern "C" fn page(arg: *mut c_void, address: u64) {
            // SAFETY: walk's own Seen.
            unsafe { (*arg.cast::<Seen>()).1.push(address) };
        }
        assert!(log.len() >= words(pages));
        let mut seen = Seen::default();
        // SAFETY: the log is as long as the format, and seen outlives the call.
        let full = unsafe {
            pn_mem_gmem_log_walk(log.as_ptr(), pages, entry, page, (&raw mut seen).cast())
        };
        (seen.0, seen.1, full)
    }

    #[test]
    fn a_log_is_bound_at_its_formats_size() {
        assert_eq!(pn_mem_gmem_log_bytes(false), 1024);
        assert_eq!(pn_mem_gmem_log_bytes(true), 4100);
    }

    #[test]
    fn a_bitmap_names_every_entry_but_the_empty_one() {
        let mut log = vec![0; BITMAP_WORDS];
        let want = [1, 31, 32, 159, 4095, 4096, ENTRIES - 1];
        for entry in want.into_iter().chain(want).chain([0]) {
            store_entry(&mut log, entry);
        }
        assert_eq!(
            walk(&log, false),
            (want.map(|i| i as c_int).to_vec(), vec![], false)
        );
    }

    #[test]
    fn a_set_names_each_page_once() {
        let mut log = vec![0; PAGES_WORDS];
        let mut want = vec![
            0x8000_1000,
            0x8000_2000,
            0x1_2345_6000,
            0x80_0000_0000,
            0xff_f000,
        ];
        for page in &want {
            store_page(&mut log, page + 0x10);
            store_page(&mut log, page + 0xffc);
        }
        let (entries, mut pages, full) = walk(&log, true);
        pages.sort_unstable();
        want.sort_unstable();
        assert_eq!((entries, pages, full), (vec![], want, false));
        // read as a bitmap, the same words name entries: the format must be the library's
        let (entries, pages, _) = walk(&log, false);
        assert!(!entries.is_empty() && pages.is_empty());
    }

    #[test]
    fn a_full_set_says_so_and_still_names_what_it_holds() {
        let mut log = vec![0; PAGES_WORDS];
        for page in 0..2000 {
            store_page(&mut log, 0x1_0000_0000 + (page << 12));
        }
        let filled = log[1..].iter().filter(|&&slot| slot != 0).count();
        let (_, pages, full) = walk(&log, true);
        assert!(full && pages.len() == filled);
    }

    #[test]
    fn an_empty_log_names_nothing() {
        for pages in [false, true] {
            assert_eq!(walk(&vec![0; words(pages)], pages), (vec![], vec![], false));
        }
    }
}
