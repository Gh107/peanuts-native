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

/// # Safety
/// The caller keeps a stable, readable mapping of len bytes for the check.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_vk_validate(ptr: *const u8, len: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    // SAFETY: mapping borrowed from the writer for this call only.
    rt_pso::check_shader_library(unsafe { std::slice::from_raw_parts(ptr, len) }).is_ok()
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
        let end = raw.get().as_ptr() as usize - json.as_ptr() as usize + raw.get().len() - 1;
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
}
