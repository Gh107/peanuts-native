// SPDX-License-Identifier: GPL-3.0-only
//! Stream result shards into the temporary Vulkan library. The caller owns
//! the table layout, fsync and atomic rename. A batch contains no handles.
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid shader save span")
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> io::Result<&'a [u8]> {
    let (head, tail) = data.split_at_checked(n).ok_or_else(invalid)?;
    *data = tail;
    Ok(head)
}

fn write_spans(mut dst: impl Write, mut pos: u64, mut plan: &[u8]) -> io::Result<u64> {
    let mut cache: Vec<(&str, File)> = Vec::new();
    let mut buf = vec![0; 128 * 1024];
    while !plan.is_empty() {
        // <QQII> absolute destination, source offset, bytes, UTF-8 path
        // length. A zero path length denotes literal bytes after the record.
        let h = take(&mut plan, 24)?;
        let dest = u64::from_le_bytes(h[..8].try_into().unwrap());
        let start = u64::from_le_bytes(h[8..16].try_into().unwrap());
        let n = u32::from_le_bytes(h[16..20].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(h[20..].try_into().unwrap()) as usize;
        if dest != pos.checked_add(15).ok_or_else(invalid)? & !15 {
            return Err(invalid());
        }
        dst.write_all(&[0; 16][..(dest - pos) as usize])?;
        pos = dest.checked_add(n as u64).ok_or_else(invalid)?;
        if len == 0 {
            if start != 0 {
                return Err(invalid());
            }
            dst.write_all(take(&mut plan, n)?)?;
            continue;
        }
        let path = std::str::from_utf8(take(&mut plan, len)?).map_err(|_| invalid())?;
        let file = if let Some(i) = cache.iter().position(|(s, _)| *s == path) {
            cache.remove(i).1
        } else {
            if cache.len() == 4 {
                cache.remove(0);
            }
            File::open(path)?
        };
        cache.push((path, file));
        let file = &mut cache.last_mut().unwrap().1;
        file.seek(SeekFrom::Start(start))?;
        let mut left = n;
        while left > 0 {
            let part = left.min(buf.len());
            file.read_exact(&mut buf[..part])?;
            dst.write_all(&buf[..part])?;
            left -= part;
        }
    }
    dst.flush()?;
    Ok(pos)
}

/// # Safety
/// path and plan point to readable slices of the supplied lengths for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_vk_append(
    path: *const u8,
    path_len: usize,
    pos: u64,
    plan: *const u8,
    len: usize,
) -> u64 {
    if path.is_null() || plan.is_null() {
        return u64::MAX;
    }
    // SAFETY: borrowed bytes live until the synchronous call returns.
    let (path, plan) = unsafe {
        (
            std::slice::from_raw_parts(path, path_len),
            std::slice::from_raw_parts(plan, len),
        )
    };
    let append = || -> io::Result<u64> {
        let path = std::str::from_utf8(path).map_err(|_| invalid())?;
        let mut file = OpenOptions::new().write(true).open(path)?;
        if file.seek(SeekFrom::End(0))? != pos {
            return Err(invalid());
        }
        write_spans(BufWriter::with_capacity(256 * 1024, file), pos, plan)
    };
    append().unwrap_or(u64::MAX)
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn c1_offset(e: &[u8]) -> u64 {
    (u64::from(u32_at(e, 56)) << 32) | u64::from(u32_at(e, 44))
}
fn mod_offset(m: &[u8]) -> u64 {
    (u64::from(u16_at(m, 14)) << 32) | u64::from(u32_at(m, 0))
}
fn slice_range(b: &[u8], start: u64, len: u64) -> Option<&[u8]> {
    b.get(usize::try_from(start).ok()?..)?
        .get(..usize::try_from(len).ok()?)
}
fn checked_table(data: &[u8], at: usize, stride: u64) -> Option<&[u8]> {
    let start = u32_at(data, at + 4);
    if start % 8 != 0 {
        return None;
    }
    let count = u64::from(u32_at(data, at));
    slice_range(data, start.into(), count.checked_mul(stride)?)
}

/// Validate dmsh_vk.lib v1 header, table alignment/bounds, entry ordering, and
/// payload ranges without depending on runtime crate `rt-pso`.
fn check_shader_library(data: &[u8]) -> Result<(), String> {
    if data.len() < 128 {
        return Err(format!("{} bytes: shorter than the header", data.len()));
    }
    let magic = u32_at(data, 0);
    if magic != 0x4b56_534d {
        return Err(format!("magic {magic:#x}, not a Vulkan shader library"));
    }
    let ver = u32_at(data, 4);
    if ver != 1 {
        return Err(format!("library format {ver}, this host reads 1"));
    }
    let entries = checked_table(data, 72, 64).ok_or("entry table out of the file")?;
    let binds = checked_table(data, 80, 24).ok_or("binding table out of the file")?;
    let modules = checked_table(data, 88, 16).ok_or("module table out of the file")?;
    let blob =
        slice_range(data, u64_at(data, 96), u64_at(data, 104)).ok_or("blob out of the file")?;
    let nbinds = (binds.len() / 24) as u64;
    let nmods = (modules.len() / 16) as u64;
    let mut prev = None;
    for (i, e) in entries.chunks_exact(64).enumerate() {
        let key = u64_at(e, 0);
        if prev.is_some_and(|p| key <= p) {
            return Err(format!("entry {i} (key {key:016x}) out of order"));
        }
        prev = Some(key);
        let b_end = u64::from(u32_at(e, 24))
            .checked_add(u64::from(u16_at(e, 28)))
            .ok_or_else(|| format!("entry {key:016x}: bindings overflow"))?;
        if b_end > nbinds {
            return Err(format!("entry {key:016x}: bindings past the table"));
        }
        let m_count = e[17];
        let m_end = u64::from(u32_at(e, 20))
            .checked_add(u64::from(m_count))
            .ok_or_else(|| format!("entry {key:016x}: modules overflow"))?;
        if m_count == 0 || m_end > nmods {
            return Err(format!("entry {key:016x}: modules past the table"));
        }
        if slice_range(blob, c1_offset(e), u32_at(e, 48).into()).is_none() {
            return Err(format!("entry {key:016x}: c1 bytes past the blob"));
        }
        if e[16] > 7 {
            return Err(format!("entry {key:016x}: stage {}", e[16]));
        }
    }
    for (i, m) in modules.chunks_exact(16).enumerate() {
        let (size, stored) = (u32_at(m, 4), u32_at(m, 8));
        if slice_range(blob, mod_offset(m), stored.into()).is_none() {
            return Err(format!("module {i} past the blob"));
        }
        if m[13] > 1 {
            return Err(format!("module {i}: codec {}", m[13]));
        }
        if size & 3 != 0 || size < 20 || (m[13] == 0 && stored != size) {
            return Err(format!(
                "module {i}: {size} bytes of SPIR-V, {stored} stored"
            ));
        }
    }
    Ok(())
}

/// # Safety
/// The caller keeps a stable, readable mapping of len bytes for the check.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_vk_validate(ptr: *const u8, len: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    // SAFETY: mapping borrowed from the writer for this call only.
    check_shader_library(unsafe { std::slice::from_raw_parts(ptr, len) }).is_ok()
}

// The shard head already contains compact, escaped JSON. Preserve its field
// order and numbers verbatim. Only the binding kind numbers are index-only.
#[derive(serde::Deserialize)]
struct IndexBatch<'a> {
    folder: String,
    first: bool,
    last: bool,
    has_shader: bool,
    kinds: std::collections::HashMap<String, u32>,
    #[serde(borrow)]
    meta: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    rows: Vec<IndexRow<'a>>,
}

#[derive(serde::Deserialize)]
struct IndexRow<'a> {
    key: String,
    st: String,
    #[serde(borrow)]
    err: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    refl: &'a serde_json::value::RawValue,
}

#[derive(serde::Deserialize)]
struct Reflection<'a> {
    #[serde(default, borrow)]
    bindings: Vec<&'a serde_json::value::RawValue>,
}

fn reflection(
    mut dst: impl Write,
    json: &str,
    kinds: &std::collections::HashMap<String, u32>,
) -> io::Result<()> {
    #[derive(serde::Deserialize)]
    struct Binding {
        kind: String,
        kind_num: Option<u32>,
    }
    let refl: Reflection = serde_json::from_str(json)?;
    let mut start = 0;
    for raw in refl.bindings {
        let b: Binding = serde_json::from_str(raw.get())?;
        let kind = kinds.get(&b.kind).ok_or_else(invalid)?;
        if let Some(n) = b.kind_num {
            if n != *kind {
                return Err(invalid());
            }
            continue;
        }
        // RawValue borrows this exact object from the input string.
        let rel = (raw.get().as_ptr() as usize)
            .checked_sub(json.as_ptr() as usize)
            .ok_or_else(invalid)?;
        let end = rel
            .checked_add(raw.get().len())
            .and_then(|n| n.checked_sub(1))
            .ok_or_else(invalid)?;
        if json.as_bytes().get(end) != Some(&b'}') {
            return Err(invalid());
        }
        dst.write_all(json.get(start..end).ok_or_else(invalid)?.as_bytes())?;
        write!(dst, ",\"kind_num\":{kind}")?;
        start = end;
    }
    dst.write_all(&json.as_bytes()[start..])
}

fn index_batch(data: &[u8]) -> io::Result<()> {
    let batch: IndexBatch = serde_json::from_slice(data)?;
    let output = |name: &str| -> io::Result<_> {
        let path = std::path::Path::new(&batch.folder).join(name);
        Ok(BufWriter::with_capacity(
            128 * 1024,
            OpenOptions::new()
                .write(true)
                .create(batch.first)
                .truncate(batch.first)
                .append(!batch.first)
                .open(path)?,
        ))
    };
    let mut index = output("index.json.tmp")?;
    let mut log = output("_vk_build.json.tmp")?;
    if batch.first {
        let meta = batch.meta.get().strip_suffix('}').ok_or_else(invalid)?;
        write!(index, "{meta},\"shaders\":{{")?;
        log.write_all(b"[")?;
    }
    let mut comma = batch.has_shader;
    for (i, row) in batch.rows.iter().enumerate() {
        let key = serde_json::to_string(&row.key)?;
        if row.st == "ok" {
            if comma {
                index.write_all(b",")?;
            }
            comma = true;
            write!(index, "{key}:")?;
            reflection(&mut index, row.refl.get(), &batch.kinds)?;
        }
        if i != 0 || !batch.first {
            log.write_all(b", ")?;
        }
        write!(
            log,
            "{{\"key\": {key}, \"st\": {}, \"err\": {}}}",
            serde_json::to_string(&row.st)?,
            row.err.get()
        )?;
    }
    if batch.last {
        index.write_all(b"}}")?;
        log.write_all(b"]")?;
    }
    index.flush()?;
    log.flush()
}

/// # Safety
/// The caller holds the JSON batch alive, immutable, for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_vk_index(data: *const u8, size: usize) -> bool {
    if data.is_null() {
        return false;
    }
    // SAFETY: borrowed from the Python writer for this call only.
    index_batch(unsafe { std::slice::from_raw_parts(data, size) }).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spans_check_alignment_truncation_and_high_offsets() {
        let mut plan = Vec::new();
        let at = 1u64 << 32;
        plan.extend(at.to_le_bytes());
        plan.extend(0u64.to_le_bytes());
        plan.extend(3u32.to_le_bytes());
        plan.extend(0u32.to_le_bytes());
        plan.extend(b"abc");
        let mut data = Vec::new();
        assert_eq!(write_spans(&mut data, at - 1, &plan).unwrap(), at + 3);
        assert_eq!(data, b"\0abc");
        for n in 1..plan.len() {
            assert!(write_spans(io::sink(), at, &plan[..n]).is_err());
        }
        assert!(write_spans(io::sink(), at - 17, &plan).is_err());
        assert!(write_spans(io::sink(), u64::MAX, &plan).is_err());
    }

    #[test]
    fn check_shader_library_validates_header_tables_and_bounds() {
        // 1 entry at 128 (64B), 0 binds at 192, 1 module at 192 (16B), blob at 208 (20B).
        let mut data = vec![0u8; 228];
        data[..4].copy_from_slice(b"MSVK");
        data[4..8].copy_from_slice(&1u32.to_le_bytes());
        data[72..76].copy_from_slice(&1u32.to_le_bytes());
        data[76..80].copy_from_slice(&128u32.to_le_bytes());
        data[80..84].copy_from_slice(&0u32.to_le_bytes());
        data[84..88].copy_from_slice(&192u32.to_le_bytes());
        data[88..92].copy_from_slice(&1u32.to_le_bytes());
        data[92..96].copy_from_slice(&192u32.to_le_bytes());
        data[96..104].copy_from_slice(&208u64.to_le_bytes());
        data[104..112].copy_from_slice(&20u64.to_le_bytes());
        // Entry: key=1, stage=0, mod_count=1, mod_start=0, c1_len=0
        data[128..136].copy_from_slice(&1u64.to_le_bytes());
        data[128 + 17] = 1;
        // Module: off=0, size=20, stored=20, variant=0, codec=0
        data[192 + 4..192 + 8].copy_from_slice(&20u32.to_le_bytes());
        data[192 + 8..192 + 12].copy_from_slice(&20u32.to_le_bytes());
        assert!(check_shader_library(&data).is_ok());

        // Short header
        assert!(check_shader_library(&data[..127]).is_err());
        // Bad magic
        let mut bad = data.clone();
        bad[0] ^= 1;
        assert!(check_shader_library(&bad).is_err());
        // Bad version
        let mut bad = data.clone();
        bad[4] = 2;
        assert!(check_shader_library(&bad).is_err());
        // Unaligned table offset
        let mut bad = data.clone();
        bad[76..80].copy_from_slice(&129u32.to_le_bytes());
        assert!(check_shader_library(&bad).is_err());
        // Out-of-bounds bindings count
        let mut bad = data.clone();
        bad[128 + 28..128 + 30].copy_from_slice(&1u16.to_le_bytes());
        assert!(check_shader_library(&bad).is_err());
        // Out-of-bounds c1 length
        let mut bad = data.clone();
        bad[128 + 48..128 + 52].copy_from_slice(&21u32.to_le_bytes());
        assert!(check_shader_library(&bad).is_err());
        // Zero modules
        let mut bad = data.clone();
        bad[128 + 17] = 0;
        assert!(check_shader_library(&bad).is_err());
        // Bad stage
        let mut bad = data.clone();
        bad[128 + 16] = 8;
        assert!(check_shader_library(&bad).is_err());
        // Bad codec
        let mut bad = data.clone();
        bad[192 + 13] = 2;
        assert!(check_shader_library(&bad).is_err());
        // Raw module stored != size
        let mut bad = data.clone();
        bad[192 + 8..192 + 12].copy_from_slice(&16u32.to_le_bytes());
        assert!(check_shader_library(&bad).is_err());
        // Module past blob
        let mut bad = data.clone();
        bad[192..196].copy_from_slice(&4u32.to_le_bytes());
        assert!(check_shader_library(&bad).is_err());

        // Duplicate / out-of-order entry keys
        let mut dup = vec![0u8; 292];
        dup[..4].copy_from_slice(b"MSVK");
        dup[4..8].copy_from_slice(&1u32.to_le_bytes());
        dup[72..76].copy_from_slice(&2u32.to_le_bytes());
        dup[76..80].copy_from_slice(&128u32.to_le_bytes());
        dup[84..88].copy_from_slice(&256u32.to_le_bytes());
        dup[88..92].copy_from_slice(&1u32.to_le_bytes());
        dup[92..96].copy_from_slice(&256u32.to_le_bytes());
        dup[96..104].copy_from_slice(&272u64.to_le_bytes());
        dup[104..112].copy_from_slice(&20u64.to_le_bytes());
        dup[128..136].copy_from_slice(&5u64.to_le_bytes());
        dup[128 + 17] = 1;
        dup[192..200].copy_from_slice(&5u64.to_le_bytes());
        dup[192 + 17] = 1;
        dup[256 + 4..256 + 8].copy_from_slice(&20u32.to_le_bytes());
        dup[256 + 8..256 + 12].copy_from_slice(&20u32.to_le_bytes());
        assert!(check_shader_library(&dup).is_err());
        dup[192..200].copy_from_slice(&4u64.to_le_bytes());
        assert!(check_shader_library(&dup).is_err());
        dup[192..200].copy_from_slice(&6u64.to_le_bytes());
        assert!(check_shader_library(&dup).is_ok());
    }
}
