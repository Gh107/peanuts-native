// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The NUP reader stays on its owner thread. Only independent RomFS shader
//! files cross the worker boundary. Merge by path order, never by completion.
use super::{
    ShaderCollector, SplitError, decode_sized_frame, scan_payload, scan_stream, sized_frame,
};
use rayon::prelude::*;
use std::borrow::Cow;
use std::io::Cursor;

const MIB: usize = 1024 * 1024;
const MAX_FILE: usize = 8 * MIB;
const MAX_BATCH: usize = 32 * MIB;
const MAX_FILES: usize = 16;

pub(super) fn candidate(rel: &str, size: u64, limit: usize) -> bool {
    size >= 8
        && size <= limit.min(MAX_FILE) as u64
        && rel.rsplit_once('.').is_some_and(|(_, ext)| {
            ["cmp", "cmpbin", "bnsh", "bfsha", "dksh", "glslc"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

struct File {
    label: String,
    data: Vec<u8>,
}

fn shader_payload(data: &[u8]) -> bool {
    data.starts_with(b"BNSH") || data.starts_with(b"FRES") || data.starts_with(&super::GLSLC_MAGIC)
}

enum Scanned {
    Shaders(Box<ShaderCollector>),
    Nested(File),
}

impl File {
    fn scan_decoded(self, out: &mut ShaderCollector, limit: usize) -> Result<(), SplitError> {
        scan_payload(Cow::Owned(self.data), &self.label, out, 1, &mut None, limit)
    }

    fn scan(self, out: &mut ShaderCollector, limit: usize) -> Result<(), SplitError> {
        let len = self.data.len() as u64;
        scan_stream(
            Cursor::new(self.data),
            len,
            &self.label,
            &self.label,
            out,
            limit,
            |cursor, _| Ok(cursor.into_inner()),
        )
    }
}

#[derive(Default)]
pub(super) struct Batch {
    files: Vec<File>,
    bytes: usize,
}

impl Batch {
    // Leave space for the next read even before its header is available.
    pub(super) fn reserve_input(
        &mut self,
        pool: &rayon::ThreadPool,
        size: usize,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        if self.bytes + size > MAX_BATCH || self.files.len() == MAX_FILES {
            self.flush(pool, out, limit)?;
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        pool: &rayon::ThreadPool,
        label: String,
        data: Vec<u8>,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        // Reserve room for both the stored bytes and the declared frame output.
        // Unknown wrappers and oversized frames keep the normal, single-file budget.
        let decoded = if sized_frame(&data, &label) {
            Some(u32::from_le_bytes(data[..4].try_into().unwrap()) as usize)
        } else if shader_payload(&data) {
            Some(0)
        } else {
            None
        };
        let file = File { label, data };
        let Some(decoded) = decoded.filter(|&n| n <= MAX_FILE.min(limit)) else {
            self.flush(pool, out, limit)?;
            return file.scan(out, limit);
        };
        let cost = file.data.len() + decoded;
        if self.bytes + cost > MAX_BATCH {
            self.flush(pool, out, limit)?;
        }
        self.bytes += cost;
        self.files.push(file);
        Ok(())
    }

    pub(super) fn flush(
        &mut self,
        pool: &rayon::ThreadPool,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        self.bytes = 0;
        if self.files.len() <= 1 {
            if let Some(file) = self.files.pop() {
                file.scan(out, limit)?;
            }
            return Ok(());
        }
        let config = out.config();
        let results: Vec<Result<Scanned, SplitError>> = pool.install(|| {
            self.files
                .par_drain(..)
                .map(|mut file| {
                    let mut local = Box::new(ShaderCollector::new(config.clone()));
                    if sized_frame(&file.data, &file.label) {
                        file.data =
                            decode_sized_frame(&file.data, &file.label, 0, &mut None, limit)?;
                        // Only the first expansion is charged to this batch.
                        // Do not multiply nested archive budgets by the worker count.
                        if !shader_payload(&file.data) {
                            return Ok(Scanned::Nested(file));
                        }
                        file.scan_decoded(&mut local, limit)?;
                    } else {
                        file.scan(&mut local, limit)?;
                    }
                    Ok(Scanned::Shaders(local))
                })
                .collect()
        });
        for result in results {
            match result? {
                Scanned::Shaders(local) => out.merge_romfs(*local)?,
                Scanned::Nested(file) => file.scan_decoded(out, limit)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_reserves_frame_output_and_room_for_the_next_read() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let mut out = ShaderCollector::new(Default::default());
        let mut batch = Batch::default();
        let mut header = (MAX_FILE as u32).to_le_bytes().to_vec();
        header.extend(super::super::ZSTD_MAGIC);
        // Each truncated frame declares 8 MiB. Three can queue without decoding.
        for i in 0..3 {
            batch
                .push(
                    &pool,
                    format!("/{i}.cmp"),
                    header.clone(),
                    &mut out,
                    MAX_FILE,
                )
                .unwrap();
        }
        assert_eq!(batch.bytes, 3 * (MAX_FILE + header.len()));
        // A fourth 8 MiB read must flush first, surfacing the truncated frames.
        assert!(
            batch
                .reserve_input(&pool, MAX_FILE, &mut out, MAX_FILE)
                .is_err()
        );
        assert_eq!(batch.bytes, 0);
        assert!(batch.files.is_empty());
    }

    #[test]
    fn candidate_obeys_both_limits() {
        assert!(candidate("shader.CMPBIN", MAX_FILE as u64, MAX_FILE));
        assert!(!candidate("shader.cmp", MAX_FILE as u64 + 1, MAX_BATCH));
        assert!(!candidate("shader.bnsh", 1025, 1024));
        assert!(!candidate("shader.cmp", 7, MAX_FILE));
        assert!(!candidate("shader.pkh", 32, MAX_FILE));
    }
}
