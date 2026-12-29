//! NXFormat 0.2 §§4,6,12. Each imported native snapshot is a flat,
//! sorted directory of NCA members. Block IDs are already final.
use super::{
    blocks::{BLOCK, Id, Member, put32, put64},
    invalid,
};
use crate::nx::format::{u32_at, u64_at};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, io};

pub(super) fn build(
    catalog: &mut [u8],
    mut roots: HashMap<Id, Vec<Member>>,
) -> io::Result<Vec<u8>> {
    let count = u32_at(catalog, 28) as usize;
    if count != roots.len() || u32_at(catalog, 20) != 1 || count > 65536 {
        return Err(invalid("unexpected NX application or snapshot count"));
    }
    let app = u64_at(catalog, u64_at(catalog, 48) as usize);
    let programs = u64_at(catalog, 56) as usize;
    let snapshots = u64_at(catalog, 64) as usize;
    let mut dirs = Vec::new();
    let mut entries = Vec::new();
    let mut files: Vec<Member> = Vec::new();
    let mut by_name = HashMap::new();
    for i in 0..count {
        let at = snapshots + 120 * i;
        let pi = u32_at(catalog, at);
        let program = if pi == u32::MAX {
            u64::MAX
        } else {
            u64_at(catalog, programs + 64 * pi as usize)
        };
        let row = &mut catalog[at..at + 120];
        let cid: Id = row[32..48].try_into().unwrap();
        let mut members = roots
            .remove(&cid)
            .ok_or_else(|| invalid("missing NX snapshot files"))?;
        members.sort_by(|a, b| a.name.cmp(&b.name));
        let size = members.iter().map(|m| m.size).sum();
        put32(row, 12, i as u32);
        put64(row, 16, size);
        let mut hash = Sha256::new();
        hash.update(b"NX-SNAPSHOT-ID\0\x03\0\x01"); // identity v3, Switch 1
        hash.update(app.to_le_bytes());
        hash.update(program.to_le_bytes());
        hash.update([row[4]]);
        hash.update(&row[8..12]);
        hash.update(cid);
        hash.update((members.len() as u32 + 1).to_le_bytes());
        hash.update([1, 0, 0, 0, 0]); // root directory, empty path
        dirs.push((entries.len(), members.len()));
        for member in members {
            hash.update([2]);
            hash.update((member.name.len() as u32).to_le_bytes());
            hash.update(member.name.as_bytes());
            hash.update(member.size.to_le_bytes());
            hash.update(member.digest);
            let id = *by_name.entry(member.name.clone()).or_insert(files.len());
            if id == files.len() {
                files.push(member);
            } else if files[id].refs != member.refs {
                // Every shared block was compared byte for byte by Output.
                return Err(invalid("conflicting NX content identifiers"));
            }
            entries.push(id);
        }
        row[56..88].copy_from_slice(&hash.finalize());
    }

    let refs: usize = files.iter().map(|f| f.refs.len()).sum();
    let file_off = 96 + dirs.len() * 16;
    let entry_off = file_off + files.len() * 64;
    let ref_off = entry_off + entries.len() * 24;
    let path_off = (ref_off + refs * 4).next_multiple_of(8);
    let len = path_off
        + entries
            .iter()
            .map(|&id| files[id].name.len())
            .sum::<usize>();
    // All row counts are bounded by three members per snapshot.
    if len > 1 << 32 {
        return Err(invalid("NX manifest too large"));
    }
    let mut out = vec![0; len];
    out[..8].copy_from_slice(b"NXMF\x01\0\x60\0");
    put64(&mut out, 8, len as u64);
    for (i, n) in [dirs.len(), files.len(), entries.len(), refs]
        .into_iter()
        .enumerate()
    {
        put32(&mut out, 16 + 4 * i, n as u32);
    }
    for (i, off) in [96, file_off, entry_off, ref_off, path_off, len - path_off]
        .into_iter()
        .enumerate()
    {
        put64(&mut out, 32 + 8 * i, off as u64);
    }
    for (i, (first, n)) in dirs.into_iter().enumerate() {
        put32(&mut out, 96 + 16 * i, first as u32);
        put32(&mut out, 100 + 16 * i, n as u32);
    }
    let mut cursor = 0;
    for (i, f) in files.iter().enumerate() {
        let row = &mut out[file_off + i * 64..];
        put64(row, 0, f.size);
        put32(row, 8, cursor);
        put32(row, 12, f.refs.len() as u32);
        row[16] = BLOCK.ilog2() as u8;
        row[20..52].copy_from_slice(&f.digest);
        for &id in &f.refs {
            put32(&mut out, ref_off + cursor as usize * 4, id);
            cursor += 1;
        }
    }
    let mut path = path_off;
    for (i, id) in entries.into_iter().enumerate() {
        let name = files[id].name.as_bytes();
        let row = &mut out[entry_off + i * 24..];
        put64(row, 0, path as u64);
        put32(row, 8, name.len() as u32);
        put32(row, 12, id as u32);
        row[16] = 2;
        out[path..path + name.len()].copy_from_slice(name);
        path += name.len();
    }
    Ok(out)
}
