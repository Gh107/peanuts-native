//! Desktop compaction of an existing NX archive. Keep the selected generation's
//! logical metadata. Remap references when identical blocks share storage.
use super::*;
mod dense;
use crate::nx::{
    ffi,
    store::{Store, Stored, decode},
};
use archives::nx::read_at::ReadAt;
use std::{
    collections::HashMap,
    ffi::{CStr, c_char},
    io::{Read, Seek, SeekFrom, Write},
    sync::Arc,
};

fn put64(data: &mut [u8], at: usize, v: u64) {
    data[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn align(out: &mut File, pos: &mut u64) -> io::Result<()> {
    let next = pos.next_multiple_of(16);
    out.write_all(&[0; 16][..(next - *pos) as usize])?;
    *pos = next;
    Ok(())
}

// Verify the completed temporary archive through the same block reader as
// the host, including the per-file digests across shared block references.
fn verify(file: File) -> io::Result<()> {
    let archive = Archive::read(&file)?;
    let store = Arc::new(Store::new(file, archive.blocks)?);
    let mut buf = vec![0; 1 << 20];
    for entry in archive.snapshots.into_iter().flat_map(|s| s.files) {
        let src = Stored::new(&store, entry)?;
        let mut hash = sha256_raw::Sha256::new();
        let mut at = 0;
        while at < src.len() {
            let n = (src.len() - at).min(buf.len() as u64) as usize;
            src.read_at(at, &mut buf[..n])?;
            hash.update(&buf[..n]);
            at += n as u64;
        }
        if hash.finish() != src.entry.digest {
            return Err(invalid("NX file digest mismatch"));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::nx) fn compact(
    src: File,
    out: File,
    encode: impl FnMut(&[u8], &mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    rewrite(src, out, false, encode)
}

pub(in crate::nx) fn rewrite(
    mut src: File,
    mut out: File,
    dense: bool,
    mut encode: impl FnMut(&[u8], &mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut h = header(&src)?;
    let mut original = Archive::read_generation(&src, h)?.blocks;
    let mut manifest = region(&src, u64_at(&h, 72), u64_at(&h, 80), 128 << 20)?;
    if sha256_raw::sha256(&manifest)[..] != h[152..184] {
        return Err(invalid("NX manifest changed during compaction"));
    }
    if dense {
        dense::group_raw(&mut original, &mut manifest)?;
    }
    let mut index = Vec::with_capacity(original.index.len());
    let mut checks = Vec::with_capacity(original.checks.len());
    let mut remap = Vec::with_capacity(original.index.len() / 24);
    let mut seen = HashMap::new();
    out.write_all(&[0; 8192])?;
    let mut pos = 8192;
    let mut stored = Vec::new();
    let mut raw = Vec::new();
    let mut frame = Vec::new();
    let mut round_trip = Vec::new();
    let mut candidate = Vec::new();
    let mut decoded = Vec::new();
    for (id, source) in original.index.chunks_exact(24).enumerate() {
        let mut record = [0; 24];
        record.copy_from_slice(source);
        let row = &mut record[..];
        let size = u32_at(row, 12) as usize;
        stored.resize(u32_at(row, 8) as usize, 0);
        read_at(&src, u64_at(row, 0), &mut stored)?;
        let bytes = if row[16] == 0 {
            &stored
        } else {
            raw.resize(size, 0);
            decode(&stored, &mut raw)?;
            &raw
        };
        let first = u32_at(row, 20) as usize * 4;
        let sums = &original.checks[first..first + size.div_ceil(SLICE) * 4];
        for (i, part) in bytes.chunks(SLICE).enumerate() {
            if crc32c(part) != u32_at(sums, i * 4) {
                return Err(invalid(format!("NX block {id} failed CRC-32C")));
            }
        }
        // Slice checks are only a lookup key. Compare the complete decoded
        // payload before sharing, even between RAW and Zstd representations.
        let key = (size, sums);
        if let Some(&prior) = seen.get(&key) {
            let prev = super::row(&original.index, prior, 24)?;
            candidate.resize(u32_at(prev, 8) as usize, 0);
            read_at(&src, u64_at(prev, 0), &mut candidate)?;
            let other = if prev[16] == 0 {
                &candidate
            } else {
                decoded.resize(size, 0);
                decode(&candidate, &mut decoded)?;
                &decoded
            };
            if bytes == other {
                remap.push(remap[prior as usize]);
                continue;
            }
        }
        seen.insert(key, id as u32);
        remap.push((index.len() / 24) as u32);
        // Avoid introducing a decode for a marginal saving. An existing
        // compressed frame has no such penalty. Count alignment in either case.
        frame.resize(stored.len(), 0);
        let n = encode(bytes, &mut frame)?;
        if n > frame.len() {
            return Err(invalid("NX compressor failed"));
        }
        let saving = stored.len().next_multiple_of(16) - n.next_multiple_of(16);
        let payload = if n > 0 && saving > 0 && (row[16] == 1 || saving >= size.div_ceil(32)) {
            round_trip.resize(size, 0);
            decode(&frame[..n], &mut round_trip)?;
            if &round_trip != bytes {
                return Err(invalid("NX compression changed a block"));
            }
            row[16] = 1;
            &frame[..n]
        } else {
            &stored
        };
        align(&mut out, &mut pos)?;
        put64(row, 0, pos);
        row[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        row[20..24].copy_from_slice(&((checks.len() / 4) as u32).to_le_bytes());
        index.extend_from_slice(row);
        checks.extend_from_slice(sums);
        out.write_all(payload)?;
        pos += payload.len() as u64;
    }
    put64(&mut h, 64, pos - 8192);
    put64(&mut h, 96, (index.len() / 24) as u64);
    put64(&mut h, 112, checks.len() as u64);
    // Media offsets are region-relative. Preserve every catalog extension
    // and manifest reference verbatim, even if the reader does not use it.
    for field in [40, 24, 72, 88, 104] {
        let len = u64_at(&h, field + 8);
        if len == 0 {
            continue;
        }
        align(&mut out, &mut pos)?;
        let old = u64_at(&h, field);
        put64(&mut h, field, pos);
        if field == 72 {
            let offset = u64_at(&manifest, 56) as usize;
            // The reader validated this table in the original generation.
            let refs = manifest
                .get_mut(offset..)
                .and_then(|r| r.get_mut(..original.refs.len()))
                .filter(|r| **r == original.refs)
                .ok_or_else(|| invalid("NX manifest references changed"))?;
            for slot in refs.chunks_exact_mut(4) {
                let new = remap
                    .get(u32_at(slot, 0) as usize)
                    .ok_or_else(|| invalid("unknown NX block reference"))?;
                slot.copy_from_slice(&new.to_le_bytes());
            }
            h[152..184].copy_from_slice(&sha256_raw::sha256(&manifest));
            put64(&mut h, 80, manifest.len() as u64);
            out.write_all(&manifest)?;
            pos += manifest.len() as u64;
        } else if field == 88 {
            out.write_all(&index)?;
            pos += index.len() as u64;
        } else if field == 104 {
            out.write_all(&checks)?;
            pos += checks.len() as u64;
        } else {
            src.seek(SeekFrom::Start(old))?;
            if io::copy(&mut (&src).take(len), &mut out)? != len {
                return Err(invalid("truncated NX metadata"));
            }
            pos += len;
        }
    }
    put64(&mut h, 16, pos);
    put64(&mut h, 216, 0);
    let hash = Sha256::new()
        .chain_update(index)
        .chain_update(checks)
        .finalize();
    h[184..216].copy_from_slice(&hash);
    let crc = crc32c(&h[..252]);
    h[252..].copy_from_slice(&crc.to_le_bytes());
    for at in [0, 4096] {
        out.seek(SeekFrom::Start(at))?;
        out.write_all(&h)?;
    }
    out.sync_all()?;
    verify(out)
}

// The script owns a private temporary directory and publishes only on success.
// The callback returns zero to retain the original frame, or a length above
// capacity for failure. It must never retain a pointer after returning.
#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_compact(
    input: *const c_char,
    temporary: *const c_char,
    encode: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> usize,
    why: *mut c_char,
    len: usize,
) -> i32 {
    // SAFETY: forward the caller's buffers and synchronous callback unchanged.
    unsafe { run(input, temporary, encode, why, len, false) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_compact_dense(
    input: *const c_char,
    temporary: *const c_char,
    encode: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> usize,
    why: *mut c_char,
    len: usize,
) -> i32 {
    // SAFETY: same contract as pn_nx_compact.
    unsafe { run(input, temporary, encode, why, len, true) }
}

unsafe fn run(
    input: *const c_char,
    temporary: *const c_char,
    encode: unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> usize,
    why: *mut c_char,
    len: usize,
    dense: bool,
) -> i32 {
    let result = ffi::guard(|| {
        // SAFETY: both UTF-8 paths are NUL-terminated for this call.
        let input = unsafe { CStr::from_ptr(input) }.to_str().map_err(invalid)?;
        let temp = unsafe { CStr::from_ptr(temporary) }
            .to_str()
            .map_err(invalid)?;
        let src = File::open(input)?;
        let out = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(temp)?;
        rewrite(src, out, dense, |bytes, frame| {
            // SAFETY: disjoint buffers, valid for the synchronous callback.
            Ok(unsafe { encode(bytes.as_ptr(), bytes.len(), frame.as_mut_ptr(), frame.len()) })
        })
    });
    match result {
        Ok(()) => 1,
        Err(e) => {
            unsafe { ffi::error(why, len, e) };
            0
        }
    }
}
