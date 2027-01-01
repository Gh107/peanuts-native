//! Expose adjacent RAW blocks as one larger input to the normal compactor.
//! The slice checks already cover exactly these bytes. No payload is moved
//! until the compactor verifies it and writes the new generation.
use super::*;

const MAX: usize = 1 << 20;

pub(super) fn group_raw(blocks: &mut Blocks, m: &mut Vec<u8>) -> io::Result<()> {
    let files = u64_at(m, 40) as usize;
    let entries = u64_at(m, 48) as usize;
    let refs = u64_at(m, 56) as usize;
    let pool = u64_at(m, 64) as usize;
    let nf = u32_at(m, 20) as usize;
    let ne = u32_at(m, 24) as usize;
    if blocks.refs.is_empty() {
        return Ok(());
    }
    // Only rewrite canonical disjoint tables. All individual ranges were
    // bounded on mount. Offsets in the name pool must move with the pool.
    if files < 96
        || files + nf * 64 > entries
        || entries + ne * 24 > refs
        || refs + blocks.refs.len() > pool
        || pool > m.len()
    {
        return Err(invalid("invalid NX table order for grouping"));
    }
    let count = blocks.index.len() / 24;
    let mut uses = vec![0u8; count];
    for r in blocks.refs.chunks_exact(4) {
        let n = uses
            .get_mut(u32_at(r, 0) as usize)
            .ok_or_else(|| invalid("invalid NX block ID"))?;
        *n = n.saturating_add(1);
    }
    let mut widths = vec![1u8; count];
    let mut cursor = 0;
    let mut kept = Vec::new();
    for f in m[files..files + nf * 64].chunks_exact_mut(64) {
        let n = u32_at(f, 12) as usize;
        if u32_at(f, 8) as usize != cursor || !(16..=20).contains(&f[16]) {
            return Err(invalid("non-contiguous NX file references"));
        }
        let ids = blocks
            .refs
            .get(cursor * 4..(cursor + n) * 4)
            .ok_or_else(|| invalid("truncated NX references"))?;
        cursor += n;
        let mut stride = 1;
        let size = u64_at(f, 0);
        let chunk = 1usize << f[16];
        if size.div_ceil(chunk as u64) != n as u64 {
            return Err(invalid("wrong NX file chunk count"));
        }
        if n > 1 && chunk < MAX {
            let first = u32_at(ids, 0) as usize;
            // A file has one chunk size. Keep it intact if any part is
            // compressed, shared, out of order, or separated by padding.
            let start = u64_at(&blocks.index, first * 24);
            let contiguous = ids.chunks_exact(4).enumerate().all(|(i, r)| {
                let id = u32_at(r, 0) as usize;
                let block = &blocks.index[id * 24..];
                id == first + i
                    && uses[id] == 1
                    && block[16] == 0
                    && start.checked_add((i * chunk) as u64) == Some(u64_at(block, 0))
                    && u64::from(u32_at(block, 12)) == (size - (i * chunk) as u64).min(chunk as u64)
            });
            if contiguous {
                stride = MAX / chunk;
                f[16] = 20;
                for i in (0..n).step_by(stride) {
                    widths[first + i] = stride.min(n - i) as u8;
                }
            }
        }
        f[8..12].copy_from_slice(&(kept.len() as u32).to_le_bytes());
        for r in ids.chunks_exact(4).step_by(stride) {
            kept.push(u32_at(r, 0) as usize);
        }
        f[12..16].copy_from_slice(&(n.div_ceil(stride) as u32).to_le_bytes());
    }
    if cursor * 4 != blocks.refs.len() {
        return Err(invalid("unclaimed NX references"));
    }
    // With no groups, keep the original tables. The name pool can start
    // immediately after an odd number of four-byte references.
    if kept.len() == cursor {
        return Ok(());
    }
    let mut map = vec![0u32; count];
    let mut id = 0;
    let mut next = 0;
    while id < count {
        let end = id + widths[id] as usize;
        map[id] = next as u32;
        let len: u32 = blocks.index[id * 24..end * 24]
            .chunks_exact(24)
            .map(|b| u32_at(b, 12))
            .sum();
        blocks.index.copy_within(id * 24..id * 24 + 24, next * 24);
        if end > id + 1 {
            for field in [8, 12] {
                let at = next * 24 + field;
                blocks.index[at..at + 4].copy_from_slice(&len.to_le_bytes());
            }
        }
        next += 1;
        id = end;
    }
    blocks.index.truncate(next * 24);
    blocks.refs.clear();
    for id in kept {
        blocks.refs.extend_from_slice(&map[id].to_le_bytes());
    }
    let end = refs + blocks.refs.len();
    let new_pool = end.next_multiple_of(8);
    let shift = pool
        .checked_sub(new_pool)
        .ok_or_else(|| invalid("unaligned NX names"))?;
    let old_len = m.len() as u64;
    for row in m[entries..entries + ne * 24].chunks_exact_mut(24) {
        let at = u64_at(row, 0);
        if at < pool as u64 || at >= old_len {
            return Err(invalid("invalid NX entry name"));
        }
        put64(row, 0, at - shift as u64);
    }
    m[refs..end].copy_from_slice(&blocks.refs);
    m[end..new_pool].fill(0);
    m.drain(new_pool..pool);
    m[28..32].copy_from_slice(&((blocks.refs.len() / 4) as u32).to_le_bytes());
    put64(m, 64, new_pool as u64);
    put64(m, 8, old_len - shift as u64);
    Ok(())
}
