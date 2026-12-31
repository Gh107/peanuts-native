// SPDX-License-Identifier: GPL-3.0-only
//! Raw global memory's table (`dmsh_abi.h` `DMSH_GMEM_MAP_*`): the placed chunks by address, as the translator's helper reads
//! them (`GlobalToStorage.cs` `TryGenerateRawStorageOp`; `vka_draw.c` `gmem_map` binds it).
//!
//! - Entry 0 is empty; its words 6 and 7 are the sink (`vk_android_spv.py` `gmem_sink`), the device address where an access in
//!   no pool goes. Entry `i + 1` is chunk `i`: start, end and delta (device address - guest address), 64 bits each, then the
//!   hint. An unused entry is all ones (start `~0`) but for its hint, which is 0.
//! - The hint in entry `c & 8191` names the entry that holds the whole 2 MiB chunk `c`, tagged with it (`c << 13 | entry`);
//!   0: none, so a missing or colliding one searches. The chunks that map to entry 0 (8192, 16384, ...) get none: written there,
//!   a hint overwrote the sink's low word.
//! - The sink is 8 KiB aligned, so its low word, read as a hint for those chunks, names entry 0, which the helper takes as none.

use std::ops::Range;

const INDEX_BITS: u32 = 13;
/// The table's entries, `DMSH_GMEM_MAP_ENTRIES` (`vka_draw.c` compares them).
pub const PN_MEM_GMEM_ENTRIES: usize = 8192;
/// The bytes of an entry, `DMSH_GMEM_MAP_ENTRY`.
pub const PN_MEM_GMEM_ENTRY: usize = 32;
/// A hint is for a chunk of this many bytes, as a power of two: `DMSH_GMEM_HINT_SHIFT`.
pub const PN_MEM_GMEM_HINT_SHIFT: u32 = 21;
/// The sink's alignment. Its buffer has twice as many bytes.
pub const PN_MEM_GMEM_SINK_ALIGN: u64 = 8192;

const _: () = assert!(PN_MEM_GMEM_ENTRIES == 1 << INDEX_BITS);
const _: () = assert!(PN_MEM_GMEM_SINK_ALIGN == 1 << INDEX_BITS);

const HINT_AT: usize = 24;
type Entry = [u8; PN_MEM_GMEM_ENTRY];

/// The chunks `[lo, hi)` holds whole, up to the last whose tag fits in a hint.
fn whole_chunks(lo: u64, hi: u64) -> Range<u64> {
    let first = lo.wrapping_add((1 << PN_MEM_GMEM_HINT_SHIFT) - 1) >> PN_MEM_GMEM_HINT_SHIFT;
    first..(hi >> PN_MEM_GMEM_HINT_SHIFT).min(1 << (32 - INDEX_BITS))
}

/// Writes the table of the chunks `(lo, hi, device address)`, which are in address order. It is never read: it lies in memory
/// the GPU reads, where that can be slow. Where two chunks' hints meet in one entry, the later one stays.
fn fill(
    table: &mut [Entry],
    sink: u64,
    chunks: impl ExactSizeIterator<Item = (u64, u64, u64)> + Clone,
) {
    let Some((first, rest)) = table.split_first_mut() else {
        return;
    };
    *first = [0; PN_MEM_GMEM_ENTRY];
    first[HINT_AT..].copy_from_slice(&sink.to_le_bytes());
    let (used, unused) = rest.split_at_mut(chunks.len().min(rest.len()));
    for (entry, (lo, hi, bda)) in used.iter_mut().zip(chunks.clone()) {
        let (words, hint) = entry.split_at_mut(HINT_AT);
        words[..8].copy_from_slice(&lo.to_le_bytes());
        words[8..16].copy_from_slice(&hi.to_le_bytes());
        words[16..].copy_from_slice(&bda.wrapping_sub(lo).to_le_bytes());
        hint.fill(0);
    }
    // Most slots can be unused. Write the sentinel in bulk before scattering hints into either part.
    let mut empty = [0xff; PN_MEM_GMEM_ENTRY];
    empty[HINT_AT..HINT_AT + 4].fill(0);
    unused.fill(empty);
    for (at, (lo, hi, _)) in (1u32..).zip(chunks).take(rest.len()) {
        for c in whole_chunks(lo, hi) {
            let slot = c as usize % PN_MEM_GMEM_ENTRIES;
            // Entry 0 holds the sink.
            if let Some(entry) = slot.checked_sub(1).and_then(|e| rest.get_mut(e)) {
                let hint = (c as u32) << INDEX_BITS | at;
                entry[HINT_AT..HINT_AT + 4].copy_from_slice(&hint.to_le_bytes());
            }
        }
    }
}

/// Writes raw global memory's table: `sink`, and the `n` placed chunks `[lo[i], hi[i])` at device address `bda[i]`, in address
/// order (`vka_mem_chunks`). Chunks past the last entry are left out.
///
/// # Safety
/// `table` must be writable for [`PN_MEM_GMEM_ENTRIES`] entries of [`PN_MEM_GMEM_ENTRY`] bytes. With `n` above 0, `lo`, `hi`
/// and `bda` must be readable for `n` values each. None of them may overlap the table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gmem_table(
    table: *mut u8,
    sink: u64,
    lo: *const u64,
    hi: *const u64,
    bda: *const u64,
    n: i32,
) {
    if table.is_null() {
        return;
    }
    let n = usize::try_from(n).unwrap_or(0);
    let [lo, hi, bda] = [lo, hi, bda].map(|p| {
        if n == 0 || p.is_null() {
            &[][..]
        } else {
            // SAFETY: the caller's contract.
            unsafe { std::slice::from_raw_parts(p, n) }
        }
    });
    // SAFETY: the caller's contract; an entry is bytes, so any address is aligned for it.
    let table = unsafe { std::slice::from_raw_parts_mut(table.cast(), PN_MEM_GMEM_ENTRIES) };
    let chunks = lo.iter().zip(hi).zip(bda);
    fill(table, sink, chunks.map(|((&lo, &hi), &bda)| (lo, hi, bda)));
}

/// The sink's address in a buffer at device address `raw`, of twice [`PN_MEM_GMEM_SINK_ALIGN`] bytes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_gmem_sink_at(raw: u64) -> u64 {
    raw.wrapping_add(PN_MEM_GMEM_SINK_ALIGN - 1) & !(PN_MEM_GMEM_SINK_ALIGN - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn made(sink: u64, chunks: &[(u64, u64, u64)]) -> Vec<Entry> {
        let mut table = vec![[0x5a; PN_MEM_GMEM_ENTRY]; PN_MEM_GMEM_ENTRIES];
        fill(&mut table, sink, chunks.iter().copied());
        table
    }

    fn word(entry: &Entry, at: usize) -> u64 {
        u64::from_le_bytes(entry[at * 8..][..8].try_into().unwrap())
    }

    fn hint(entry: &Entry) -> u32 {
        word(entry, 3) as u32
    }

    #[test]
    fn entries_sink_and_unused_entries_lie_where_the_helper_reads_them() {
        let table = made(0x1234_5678_0000_2000, &[(0x1000, 0x3000, 0x9_0000_1000)]);
        assert_eq!([0, 1, 2].map(|w| word(&table[0], w)), [0; 3]);
        assert_eq!(word(&table[0], 3), 0x1234_5678_0000_2000);
        assert_eq!(
            [0, 1, 2, 3].map(|w| word(&table[1], w)),
            [0x1000, 0x3000, 0x9_0000_0000, 0]
        );
        for entry in &table[2..] {
            assert_eq!([0, 1, 2].map(|w| word(entry, w)), [u64::MAX; 3]);
            assert_eq!(word(entry, 3), 0xffff_ffff_0000_0000);
        }
    }

    #[test]
    fn a_hint_names_the_chunk_that_holds_all_of_it() {
        // Whole: chunks 2 and 3; the parts of 1 and 4 are not.
        let table = made(0, &[(3 * MIB, 9 * MIB, 0)]);
        let hints = [1, 2, 3, 4].map(|e: usize| hint(&table[e]));
        assert_eq!(hints, [0, 2 << 13 | 1, 3 << 13 | 1, 0]);
    }

    #[test]
    fn rebuilding_a_shorter_map_resets_entries_before_writing_hints() {
        let old = [1, 2, 3, 4].map(|i| (i * 2 * MIB, (i + 1) * 2 * MIB, 0));
        let mut table = made(0, &old);
        let new = [(4 * MIB, 8 * MIB, 0), (8 * MIB, 9 * MIB, 0)];
        fill(&mut table, 8192, new.into_iter());
        assert_eq!(hint(&table[1]), 0);
        assert_eq!(word(&table[2], 3), 2 << 13 | 1);
        assert_eq!(word(&table[3], 0), u64::MAX);
        assert_eq!(word(&table[3], 3), 0xffff_ffff_0000_0000 | 3 << 13 | 1);
        assert_eq!(word(&table[4], 3), 0xffff_ffff_0000_0000);
    }

    #[test]
    fn a_chunk_at_entry_0_leaves_the_sink_alone() {
        let at = 8192 << PN_MEM_GMEM_HINT_SHIFT;
        let table = made(0x7000_2000, &[(at, at + 4 * MIB, 0)]);
        assert_eq!(word(&table[0], 3), 0x7000_2000);
        assert_eq!(hint(&table[1]) >> 13, 8193);
    }

    #[test]
    fn the_later_of_two_hints_in_one_entry_stays() {
        let far = 8197 << PN_MEM_GMEM_HINT_SHIFT;
        let table = made(0, &[(10 * MIB, 12 * MIB, 0), (far, far + 2 * MIB, 0)]);
        assert_eq!(hint(&table[5]), 8197 << 13 | 2);
    }

    #[test]
    fn a_chunk_whose_tag_does_not_fit_gets_no_hint() {
        let end = 1u64 << 40;
        let table = made(0, &[(end - 2 * MIB, end + 2 * MIB, 0)]);
        assert_eq!(hint(&table[8191]), 0x7ffff << 13 | 1);
        assert!(table[1..8191].iter().all(|e| hint(e) == 0));
    }

    #[test]
    fn chunks_past_the_last_entry_are_left_out() {
        let chunks: Vec<_> = (0..8200).map(|i| (i * 4096, i * 4096 + 4096, 0)).collect();
        let table = made(0, &chunks);
        assert_eq!(word(&table[8191], 0), 8190 * 4096);
    }

    #[test]
    fn no_chunks_need_no_arrays() {
        let mut table = vec![[0x5au8; PN_MEM_GMEM_ENTRY]; PN_MEM_GMEM_ENTRIES];
        let none = std::ptr::null();
        for n in [0, -1] {
            // SAFETY: the table has every entry, and without chunks no array is read.
            unsafe { pn_mem_gmem_table(table.as_mut_ptr().cast(), 7, none, none, none, n) };
            assert!(table == made(7, &[]));
        }
    }

    #[test]
    fn the_sink_is_aligned_and_inside_its_buffer() {
        for raw in (0x1_0000_0000u64..0x1_0002_0000).step_by(16) {
            let sink = pn_mem_gmem_sink_at(raw);
            assert_eq!(sink % PN_MEM_GMEM_SINK_ALIGN, 0);
            assert!(sink >= raw && sink + 16 <= raw + 2 * PN_MEM_GMEM_SINK_ALIGN);
        }
    }
}
