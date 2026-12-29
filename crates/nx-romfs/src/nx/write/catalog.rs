//! NXCT v1. Each native snapshot is self-contained, with its own CNMT.
//! Store the active display in the application and previous ones in NXSM.
use super::{
    ArchiveInput, SnapshotType,
    blocks::{put32, put64},
    invalid,
};
use sha2::{Digest, Sha256};
use std::io;

const NONE: u32 = u32::MAX;
fn text(pool: &mut Vec<u8>, row: &mut [u8], at: usize, value: Option<String>) {
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        put32(row, at, pool.len() as u32);
        put32(row, at + 4, v.len() as u32);
        pool.extend(v.bytes());
    } else {
        put32(row, at, NONE);
    }
}

#[derive(Default)]
struct Media(Vec<(u32, Vec<u8>)>);
impl Media {
    fn add(&mut self, kind: u32, v: Option<Vec<u8>>) -> u32 {
        let Some(v) = v else { return NONE };
        let id = self.0.len();
        self.0.push((kind, v));
        id as u32
    }
    fn encode(self) -> io::Result<Vec<u8>> {
        if self.0.is_empty() {
            return Ok(vec![]);
        }
        let start = 32 + 64 * self.0.len();
        let mut out = vec![0; start];
        out[..8].copy_from_slice(b"NXMD\x01\0\x20\0");
        put32(&mut out, 16, self.0.len() as u32);
        put32(&mut out, 20, 64);
        put32(&mut out, 24, 32);
        put32(&mut out, 28, start as u32);
        for (i, (kind, data)) in self.0.into_iter().enumerate() {
            let at = out.len().next_multiple_of(16);
            if at + data.len() > 64 << 20 {
                return Err(invalid("NX media too large"));
            }
            let row = &mut out[32 + i * 64..];
            put32(row, 0, kind);
            put64(row, 4, data.len() as u64);
            put64(row, 12, data.len() as u64);
            put64(row, 20, at as u64);
            row[28..60].copy_from_slice(&Sha256::digest(&data));
            out.resize(at, 0);
            out.extend(data);
        }
        let size = out.len();
        put64(&mut out, 8, size as u64);
        Ok(out)
    }
}

pub(super) fn build(input: ArchiveInput) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let ArchiveInput {
        app_id,
        mut snapshots,
    } = input;
    snapshots.sort_by_key(|s| {
        (
            s.program_id.unwrap_or(u64::MAX),
            s.snapshot_type as u8,
            s.numeric_version,
            s.content_id,
        )
    });
    let mut app = [0; 80];
    put64(&mut app, 0, app_id);
    app[8] = 1;
    put32(&mut app, 24, snapshots.len() as u32);
    for pos in [28, 36, 44, 56, 68] {
        put32(&mut app, pos, NONE);
    }
    let mut programs = vec![];
    let mut rows = vec![];
    let mut media = Media::default();
    let mut pool = vec![];
    let mut history = vec![0; 24];
    let mut native = vec![0; 16];
    let mut hints = vec![0; 16];
    let mut prev = None;
    let owner = snapshots
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            let d = &s.metadata;
            d.icon.is_some() || d.title.is_some() || d.nacp.is_some() || d.publisher.is_some()
        })
        .max_by_key(|(_, s)| (s.program_id == Some(app_id), s.numeric_version))
        .map(|(i, _)| i);
    for (i, s) in snapshots.into_iter().enumerate() {
        let mut row = [0; 120];
        let n = i as u32;
        if let Some(pid) = s.program_id {
            if prev != Some(pid) {
                let mut program = [0; 64];
                put64(&mut program, 0, pid);
                program[12] = u8::from(pid != app_id);
                put32(&mut program, 32, n);
                put32(&mut program, 40, NONE);
                programs.extend(program);
                prev = Some(pid);
            }
            let at = programs.len() - 64;
            let count = n + 1 - crate::nx::format::u32_at(&programs, at + 32);
            put32(&mut programs, at + 36, count);
            put32(&mut row, 0, (at / 64) as u32);
        } else {
            put32(&mut row, 0, NONE);
        }
        app[9] |= match s.snapshot_type {
            SnapshotType::Base => 1,
            SnapshotType::Dlc => 2,
            _ => 0,
        };
        row[4] = s.snapshot_type as u8;
        put32(&mut row, 8, s.numeric_version);
        text(&mut pool, &mut row, 24, s.display_version);
        row[32..48].copy_from_slice(&s.content_id);
        if let Some(id) = s.build_id {
            row[5] = 1;
            row[88..].copy_from_slice(&id);
        }
        rows.extend(row);
        if !s.digests.is_empty() && hints.len() + 24 + s.digests.len() <= 8 << 20 {
            hints.extend(n.to_le_bytes());
            hints.extend(((s.digests.len() / 48) as u32).to_le_bytes());
            hints.extend(s.content_id);
            hints.extend(s.digests);
        }
        if let Some(data) = s.npdm {
            let mut r = [0; 16];
            put32(&mut r, 0, n);
            put32(&mut r, 4, media.add(3, Some(data)));
            native.extend(r);
        }
        let d = s.metadata;
        if d.icon.is_none() && d.nacp.is_none() && d.title.is_none() && d.publisher.is_none() {
            continue;
        }
        let mut r = [0; 48];
        put32(&mut r, 0, n);
        text(&mut pool, &mut r, 4, d.title);
        text(&mut pool, &mut r, 12, d.publisher);
        let png = d.icon.as_ref().is_some_and(|b| b.starts_with(b"\x89PNG"));
        put32(&mut r, 20, media.add(if png { 1 } else { 2 }, d.icon));
        put32(&mut r, 24, media.add(4, d.nacp));
        if Some(i) == owner {
            app[28..48].copy_from_slice(&r[4..24]);
            app[56..60].copy_from_slice(&r[24..28]);
            put32(&mut app, 68, n);
        } else {
            history.extend(r);
        }
    }
    put32(&mut app, 16, (programs.len() / 64) as u32);
    let mut out = vec![0; 128];
    out[..8].copy_from_slice(b"NXCT\x01\0\x80\0");
    for (id, width, data) in [(0, 80, &app[..]), (1, 64, &programs), (2, 120, &rows)] {
        let at = out.len();
        put32(&mut out, 20 + id * 4, (data.len() / width) as u32);
        put64(&mut out, 48 + id * 8, at as u64);
        out.extend(data);
    }
    let ext = out.len();
    let standard = usize::from(history.len() > 24) + usize::from(native.len() > 16);
    let present = hints.len() > 16
        && ext + (standard + 1) * 40 + pool.len() + history.len() + native.len() + hints.len()
            <= 16 << 20;
    let count = standard + usize::from(present);
    if count > 0 {
        put32(&mut out, 40, count as u32);
        put64(&mut out, 88, ext as u64);
        out.resize(ext + count * 32, 0);
    }
    let strings = out.len();
    put64(&mut out, 96, strings as u64);
    put64(&mut out, 104, pool.len() as u64);
    out.extend(pool);
    let mut at = ext;
    for (id, magic, head, width, mut data) in [
        (0x10004, b"NXSM\x01\0\x18\0", 24, 48, history),
        (0x10005, b"NXNM\x01\0\x10\0", 16, 16, native),
    ] {
        if data.len() == head {
            continue;
        }
        data[..8].copy_from_slice(magic);
        let n = (data.len() - head) / width;
        put32(&mut data, 8, n as u32);
        let offset = out.len().next_multiple_of(8);
        put32(&mut out, at, id);
        put32(&mut out, at + 4, 1);
        put32(&mut out, at + 8, 1);
        put64(&mut out, at + 16, offset as u64);
        put64(&mut out, at + 24, data.len() as u64);
        out.resize(offset, 0);
        out.extend(data);
        at += 32;
    }
    // Application-owned, optional NXCT extension. Other readers skip it.
    if present {
        hints[..8].copy_from_slice(b"PNFH\x01\0\x10\0");
        let offset = out.len().next_multiple_of(8);
        put32(&mut out, at, super::super::format::FILE_HASHES);
        put32(&mut out, at + 8, 1);
        put64(&mut out, at + 16, offset as u64);
        put64(&mut out, at + 24, hints.len() as u64);
        out.resize(offset, 0);
        out.extend(hints);
    }
    let size = out.len();
    put64(&mut out, 8, size as u64);
    Ok((out, media.encode()?))
}
