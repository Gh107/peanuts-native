use crate::nx::{
    format::{Block, Blocks, Entry, SLICE},
    invalid,
};
use archives::nx::read_at::{FileAt, ReadAt};
use std::{
    collections::VecDeque,
    fs::File,
    io,
    sync::{Arc, Mutex},
};
pub struct Stored {
    store: Arc<Store>,
    pub(crate) entry: Entry,
}

impl Stored {
    pub fn new(store: &Arc<Store>, entry: Entry) -> io::Result<Self> {
        if entry.size > 0 && !(65536..=1048576).contains(&entry.chunk_size_bytes) {
            return Err(invalid("invalid NX chunk size"));
        }
        Ok(Self {
            store: store.clone(),
            entry,
        })
    }
}

impl ReadAt for Stored {
    fn len(&self) -> u64 {
        self.entry.size
    }
    fn read_at(&self, mut rel: u64, mut dst: &mut [u8]) -> io::Result<()> {
        let f = &self.entry;
        if rel > f.size || dst.len() as u64 > f.size - rel {
            return Err(invalid("past end of NX file"));
        }
        while !dst.is_empty() {
            let chunk = u64::from(f.chunk_size_bytes);
            let b = self.store.blocks.get(f, (rel / chunk) as usize)?;
            let start = (rel % chunk) as usize;
            let size = b.logical_size as usize;
            if start >= size {
                return Err(invalid("short NX block"));
            }
            let n = dst.len().min(size - start);
            if b.codec == 0 {
                let lo = start / SLICE * SLICE;
                let hi = (start + n).next_multiple_of(SLICE).min(size);
                if lo == start && hi == start + n {
                    self.store
                        .file
                        .read_at(b.offset + lo as u64, &mut dst[..n])?;
                    b.verify(lo, &dst[..n])?;
                } else {
                    let mut raw = vec![0; hi - lo];
                    self.store.file.read_at(b.offset + lo as u64, &mut raw)?;
                    b.verify(lo, &raw)?;
                    dst[..n].copy_from_slice(&raw[start - lo..start - lo + n]);
                }
            } else {
                dst[..n].copy_from_slice(&self.store.compressed(&b)?[start..start + n]);
            }
            rel += n as u64;
            dst = &mut dst[n..];
        }
        Ok(())
    }
}

pub struct Store {
    blocks: Blocks,
    file: FileAt,
    cache: Mutex<VecDeque<(u32, Arc<[u8]>)>>,
}

impl Store {
    pub fn new(file: File, blocks: Blocks) -> io::Result<Self> {
        Ok(Self {
            file: FileAt::of(file)?,
            blocks,
            cache: Mutex::default(),
        })
    }
    fn compressed(&self, b: &Block) -> io::Result<Arc<[u8]>> {
        {
            let mut cache = self.cache.lock().unwrap();
            if let Some(i) = cache.iter().position(|(id, _)| *id == b.index) {
                let hit = cache.remove(i).unwrap();
                cache.push_front(hit.clone());
                return Ok(hit.1);
            }
        }
        let size = b.logical_size as usize;
        if b.codec != 1 || size > 1 << 20 || b.stored_size > 2 << 20 {
            return Err(invalid("invalid NX block"));
        }
        let mut data = vec![0; b.stored_size as usize];
        self.file.read_at(b.offset, &mut data)?;
        let mut decoded = vec![0; size];
        decode(&data, &mut decoded)?;
        let decoded: Arc<[u8]> = decoded.into();
        b.verify(0, &decoded)?;
        let mut cache = self.cache.lock().unwrap();
        cache.push_front((b.index, decoded.clone()));
        while cache.iter().map(|(_, v)| v.as_ref().len()).sum::<usize>() > 8 << 20 {
            cache.pop_back();
        }
        Ok(decoded)
    }
}

/// Use the same single-file decoder as archives. One-shot decoding uses the
/// caller's output buffer as history, independent of the claimed window.
pub(crate) fn decode(src: &[u8], dst: &mut [u8]) -> io::Result<()> {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn ZSTD_findFrameCompressedSize(src: *const c_void, n: usize) -> usize;
        fn ZSTD_getFrameContentSize(src: *const c_void, n: usize) -> u64;
        fn ZSTD_decompress(dst: *mut c_void, cap: usize, src: *const c_void, n: usize) -> usize;
    }
    let ptr = src.as_ptr().cast();
    // SAFETY: these slices are disjoint and valid for the advertised lengths.
    if !src.starts_with(&archives::zstd_dec::ZSTD_MAGIC)
        || unsafe {
            ZSTD_findFrameCompressedSize(ptr, src.len()) != src.len()
                || ZSTD_getFrameContentSize(ptr, src.len()) != dst.len() as u64
                || ZSTD_decompress(dst.as_mut_ptr().cast(), dst.len(), ptr, src.len()) != dst.len()
        }
    {
        return Err(invalid("invalid NX Zstd frame"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_frame_with_an_exact_output_size() {
        let mut frame = vec![40, 181, 47, 253, 32, 4, 35, 0, 0, 9];
        let mut dst = [0; 4];
        decode(&frame, &mut dst).unwrap();
        assert_eq!(dst, [9; 4]);
        assert!(decode(&frame, &mut [0; 3]).is_err());
        frame.extend_from_within(..);
        assert!(decode(&frame, &mut dst).is_err());
    }
}
