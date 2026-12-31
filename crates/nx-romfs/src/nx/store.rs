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
        let mut encoded = Vec::new();
        while !dst.is_empty() {
            let chunk = u64::from(f.chunk_size_bytes);
            let b = self.store.blocks.get(f, (rel / chunk) as usize)?;
            let start = (rel % chunk) as usize;
            let size = b.logical_size as usize;
            if start >= size {
                return Err(invalid("short NX block"));
            }
            let mut n = dst.len().min(size - start);
            if b.codec == 0 {
                let lo = start / SLICE * SLICE;
                let hi = (start + n).next_multiple_of(SLICE).min(size);
                if lo == start && hi == start + n {
                    let first = n;
                    let at = b.offset + lo as u64;
                    let mut next = (rel / chunk) as usize + 1;
                    // Batch adjacent full raw blocks, keeping each block's
                    // slice checks. A shared or compressed block ends the run.
                    while n + chunk as usize <= dst.len().min(1 << 20) {
                        let block = self.store.blocks.get(f, next)?;
                        if block.codec != 0 || block.offset != at + n as u64 {
                            break;
                        }
                        n += chunk as usize;
                        next += 1;
                    }
                    self.store.file.read_at(at, &mut dst[..n])?;
                    b.verify(lo, &dst[..first])?;
                    for (i, part) in dst[first..n].chunks_exact(chunk as usize).enumerate() {
                        self.store
                            .blocks
                            .get(f, (rel / chunk) as usize + 1 + i)?
                            .verify(0, part)?;
                    }
                } else if hi - lo <= SLICE {
                    let raw = self.store.cached(&b, lo, hi - lo)?;
                    dst[..n].copy_from_slice(&raw[start - lo..start - lo + n]);
                } else {
                    let mut raw = vec![0; hi - lo];
                    self.store.file.read_at(b.offset + lo as u64, &mut raw)?;
                    b.verify(lo, &raw)?;
                    dst[..n].copy_from_slice(&raw[start - lo..start - lo + n]);
                }
            } else if start == 0 && n == size {
                // Stream whole blocks into the caller. Reuse the input buffer
                // for this read and leave the cache for partial reads.
                self.store.inflate(&b, &mut encoded, &mut dst[..n])?;
                b.verify(0, &dst[..n])?;
            } else {
                dst[..n].copy_from_slice(&self.store.cached(&b, 0, size)?[start..start + n]);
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
    cache: Mutex<Cache>,
}

impl Store {
    pub fn new(file: File, blocks: Blocks) -> io::Result<Self> {
        Ok(Self {
            file: FileAt::of(file)?,
            blocks,
            cache: Mutex::default(),
        })
    }
    fn inflate(&self, b: &Block, data: &mut Vec<u8>, dst: &mut [u8]) -> io::Result<()> {
        data.resize(b.stored_size as usize, 0);
        self.file.read_at(b.offset, data)?;
        decode(data, dst)
    }
    // Only partial reads enter the cache.
    fn cached(&self, b: &Block, lo: usize, len: usize) -> io::Result<Arc<Vec<u8>>> {
        let key = (b.index, lo);
        if let Some(hit) = self.cache.lock().unwrap().get(key) {
            return Ok(hit);
        }
        // Do I/O, decompression and CRC outside the lock. A compressed block
        // has one key since its codec and logical size are fixed by the index.
        let mut bytes = vec![0; len];
        if b.codec == 0 {
            self.file.read_at(b.offset + lo as u64, &mut bytes)?;
        } else {
            self.inflate(b, &mut Vec::new(), &mut bytes)?;
        }
        b.verify(lo, &bytes)?;
        Ok(self.cache.lock().unwrap().insert(key, Arc::new(bytes)))
    }
}

type Key = (u32, usize);

// Second chance eviction keeps hot slices during a stream of misses. Limit
// the number of entries too, since a file's final block can be a single byte.
struct Cached {
    key: Key,
    data: Arc<Vec<u8>>,
    used: bool,
}

#[derive(Default)]
struct Cache {
    buckets: Vec<Vec<Cached>>,
    queue: VecDeque<Key>,
    bytes: usize,
}

impl Cache {
    // Block IDs are dense. Spread adjacent slices of the same raw block
    // across buckets too. The full key is always checked, even on collision.
    fn bucket(&mut self, (id, lo): Key) -> &mut Vec<Cached> {
        if self.buckets.is_empty() {
            self.buckets.resize_with(256, Vec::new);
        }
        &mut self.buckets[(id as usize ^ (lo / SLICE * 71)) & 255]
    }

    fn get(&mut self, key: Key) -> Option<Arc<Vec<u8>>> {
        let hit = self.bucket(key).iter_mut().find(|entry| entry.key == key)?;
        hit.used = true;
        Some(hit.data.clone())
    }

    fn insert(&mut self, key: Key, data: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
        // Another reader may have filled the same slot while we verified it.
        if let Some(hit) = self.get(key) {
            return hit;
        }
        while self.bytes + data.as_ref().len() > 8 << 20 || self.queue.len() >= 512 {
            let oldest = self.queue.pop_front().unwrap();
            let bucket = self.bucket(oldest);
            let i = bucket.iter().position(|e| e.key == oldest).unwrap();
            if std::mem::take(&mut bucket[i].used) {
                self.queue.push_back(oldest);
            } else {
                self.bytes -= bucket.swap_remove(i).data.as_ref().len();
            }
        }
        self.bytes += data.as_ref().len();
        self.queue.push_back(key);
        self.bucket(key).push(Cached {
            key,
            data: data.clone(),
            used: false,
        });
        data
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
    fn cache_bounds_collisions_and_racing_fills() {
        let mut cache = Cache::default();
        let data = Arc::new(vec![1; SLICE]);
        let first = cache.insert((0, 0), data.clone());
        // A second in-flight fill must not charge the same bytes twice.
        let other = cache.insert((0, 0), Arc::new(vec![2; SLICE]));
        assert!(Arc::ptr_eq(&first, &other));
        assert_eq!(cache.bytes, SLICE);
        for id in 1..=512 {
            cache.insert((id, 0), data.clone());
        }
        assert!(cache.get((0, 0)).is_some());
        assert!(cache.get((1, 0)).is_none());
        assert!(cache.get((256, 0)).is_some());
        assert_eq!(cache.bytes, 8 << 20);
        let big = Arc::new(vec![3; 1 << 20]);
        // The two hits above have a second chance, so a mixture of small
        // and large entries can leave the cache below its byte limit.
        for id in 0..20 {
            cache.insert((id, SLICE), big.clone());
            assert!(cache.bytes <= 8 << 20);
        }
        assert_eq!(cache.bytes, 8 << 20);
        assert_eq!(cache.queue.len(), 8);
        for id in 0..600 {
            cache.insert((id, 2 * SLICE), Arc::new(vec![4]));
        }
        assert_eq!(cache.queue.len(), 512);
        assert_eq!(cache.bytes, 512);
    }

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
