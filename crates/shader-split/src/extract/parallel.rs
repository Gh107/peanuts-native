// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The NUP reader stays on its owner thread. Only independent RomFS shader
//! files cross the worker boundary. Merge by path order, never by completion.
use super::{
    ShaderCollector, SplitError, decode_sized_frame, scan_payload, scan_stream, sized_frame,
};
use rayon::ScopeFifo;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::mpsc::{self, Receiver};

const MIB: usize = 1024 * 1024;
const MAX_FILE: usize = 8 * MIB;
const MAX_BATCH: usize = 16 * MIB;
const MAX_FILES: usize = 8;

pub(super) fn candidate(rel: &str, size: u64, limit: usize) -> bool {
    size >= 8
        && size <= limit.min(MAX_FILE) as u64
        && rel.rsplit_once('.').is_some_and(|(_, ext)| {
            [
                "cmp", "cmpbin", "bnsh", "bfsha", "dksh", "glslc", "gz", "spkg", "zl_",
            ]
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
    Shaders(Box<ShaderCollector>, Vec<u8>),
    Nested(File),
    LinkArchive(File),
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

struct Pending {
    bytes: usize,
    result: Receiver<Result<Scanned, SplitError>>,
}

// Read ahead while workers scan. Each result has one slot, so a slow early
// file cannot block a later worker from publishing its answer and returning.
#[derive(Default)]
pub(super) struct Batch {
    files: VecDeque<Pending>,
    bytes: usize,
    spare: Vec<u8>,
}

impl Batch {
    fn merge_next(&mut self, out: &mut ShaderCollector, limit: usize) -> Result<(), SplitError> {
        let job = self.files.pop_front().expect("pending shader file");
        self.bytes -= job.bytes;
        let result = job
            .result
            .recv()
            .map_err(|_| super::bad("NUP", "shader worker ended"))??;
        match result {
            Scanned::Shaders(local, bytes) => {
                // Return reader-owned allocations on the allocating thread.
                // Keep only one reusable buffer, inside the same byte budget.
                if bytes.capacity() > self.spare.capacity() && bytes.capacity() <= MAX_FILE {
                    self.spare = bytes;
                }
                out.merge_romfs(*local)
            }
            Scanned::Nested(file) => file.scan_decoded(out, limit),
            Scanned::LinkArchive(file) => {
                super::linkdata::scan(&file.data, 0, &file.label, out, limit)
            }
        }
    }

    pub(super) fn input(
        &mut self,
        size: usize,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<Vec<u8>, SplitError> {
        self.reserve_input(size, out, limit)?;
        let mut data = std::mem::take(&mut self.spare);
        if data.capacity() < size || data.capacity() > size.saturating_mul(2) {
            data = Vec::new();
        }
        data.resize(size, 0);
        Ok(data)
    }

    pub(super) fn reserve_input(
        &mut self,
        size: usize,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        while !self.files.is_empty()
            && (self.bytes + size > MAX_BATCH || self.files.len() >= MAX_FILES)
        {
            self.merge_next(out, limit)?;
        }
        if self
            .bytes
            .saturating_add(size)
            .saturating_add(self.spare.capacity())
            > MAX_BATCH
        {
            self.spare = Vec::new();
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        scope: &ScopeFifo<'_>,
        label: String,
        data: Vec<u8>,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        let decoded = if sized_frame(&data, &label) {
            Some(u32::from_le_bytes(data[..4].try_into().unwrap()) as usize)
        } else if shader_payload(&data) {
            Some(0)
        } else {
            None
        };
        let file = File { label, data };
        let Some(decoded) = decoded.filter(|&n| n <= MAX_FILE.min(limit)) else {
            self.flush(out, limit)?;
            return file.scan(out, limit);
        };
        self.enqueue(
            scope,
            file.data.len() + decoded,
            out,
            limit,
            move |local, _| {
                let mut file = file;
                if sized_frame(&file.data, &file.label) {
                    file.data = decode_sized_frame(&file.data, &file.label, 0, &mut None, limit)?;
                    if !shader_payload(&file.data) {
                        return Ok(Some(Scanned::Nested(file)));
                    }
                    file.scan_decoded(local, limit)?;
                } else {
                    file.scan(local, limit)?;
                }
                Ok(None)
            },
        )
    }

    pub(super) fn link_entry(
        &mut self,
        scope: Option<&ScopeFifo<'_>>,
        label: String,
        data: Vec<u8>,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        use super::linkdata;
        let mut data = data;
        let expansion = linkdata::expanded_size(&data).unwrap_or(0);
        let cost = data.capacity().saturating_add(expansion);
        let Some(scope) = scope.filter(|_| expansion <= limit) else {
            self.flush(out, limit)?;
            let (data, base) = linkdata::decode_for_scan(&mut data, &label, limit, false)?;
            return linkdata::scan(&data, base, &label, out, limit);
        };
        // Two jobs larger than half the window cannot run together.
        // Share their chunks on this pool even if one job fits the window.
        self.enqueue(scope, cost, out, limit, move |local, recycle| {
            let mut input = data;
            let (data, base) =
                linkdata::decode_for_scan(&mut input, &label, limit, cost > MAX_BATCH / 2)?;
            if linkdata::has_archive(&data) {
                return Ok(Some(Scanned::LinkArchive(File { label, data })));
            }
            local.extend(super::extract_glslc_at(&data, &label, false, base)?)?;
            *recycle = if expansion == 0 { data } else { input };
            Ok(None)
        })?;
        if cost > MAX_BATCH {
            self.flush(out, limit)?;
        }
        Ok(())
    }

    fn enqueue(
        &mut self,
        scope: &ScopeFifo<'_>,
        bytes: usize,
        out: &mut ShaderCollector,
        limit: usize,
        scan: impl FnOnce(&mut ShaderCollector, &mut Vec<u8>) -> Result<Option<Scanned>, SplitError>
        + Send
        + 'static,
    ) -> Result<(), SplitError> {
        self.reserve_input(bytes, out, limit)?;
        let config = out.config().clone();
        let (tx, result) = mpsc::sync_channel(1);
        scope.spawn_fifo(move |_| {
            let mut local = Box::new(ShaderCollector::new(config));
            let mut recycle = Vec::new();
            let answer = scan(&mut local, &mut recycle)
                .map(|nested| nested.unwrap_or(Scanned::Shaders(local, recycle)));
            // An earlier path may have failed and dropped its remaining receivers.
            let _ = tx.send(answer);
        });
        self.files.push_back(Pending { bytes, result });
        self.bytes += bytes;
        Ok(())
    }

    pub(super) fn flush(
        &mut self,
        out: &mut ShaderCollector,
        limit: usize,
    ) -> Result<(), SplitError> {
        while !self.files.is_empty() {
            self.merge_next(out, limit)?;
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
        pool.in_place_scope_fifo(|scope| {
            let mut out = ShaderCollector::new(Default::default());
            let mut batch = Batch::default();
            let mut header = (MAX_FILE as u32).to_le_bytes().to_vec();
            header.extend(super::super::ZSTD_MAGIC);
            // The truncated frame can queue. Its error is observed in path order.
            let cost = MAX_FILE + header.len();
            batch
                .push(scope, "/first.cmp".into(), header, &mut out, MAX_FILE)
                .unwrap();
            assert_eq!(batch.bytes, cost);
            // A second 8 MiB read must flush first, surfacing the truncated frames.
            assert!(batch.reserve_input(MAX_FILE, &mut out, MAX_FILE).is_err());
            assert_eq!(batch.bytes, 0);
            assert!(batch.files.is_empty());
        });
    }

    #[test]
    fn candidate_obeys_both_limits() {
        assert!(candidate("shader.CMPBIN", MAX_FILE as u64, MAX_FILE));
        assert!(candidate(
            "STAGE/ST110/ST110.pktf.ZL_",
            MAX_FILE as u64,
            MAX_FILE
        ));
        assert!(!candidate("shader.cmp", MAX_FILE as u64 + 1, MAX_BATCH));
        assert!(!candidate("shader.bnsh", 1025, 1024));
        assert!(!candidate("shader.cmp", 7, MAX_FILE));
        assert!(!candidate("shader.pkh", 32, MAX_FILE));
    }
}
