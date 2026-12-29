//! Build plaintext, self-contained DNCAs over the importer's selected views.
//! Encoded payload blocks use a bounded cache shared by the sections of one NCA.
//! No encrypted headers, original signatures or BKTR dependencies are copied.
use super::blocks::{BLOCK, Id, Member, Output, put32, put64};
use super::{Package, Stream, Trees, invalid};
use crate::nx::sha256::Sha256;
use archives::{pfs0::pfs0_header, romfs::romfs_layout_aligned};
use std::io::{self, Read};

const SECTOR: u64 = 512;
type Digest32 = [u8; 32];
pub(super) type Files = Vec<(String, Part)>;

// One descriptor per file. Only assembled sections need a read cursor.
pub(super) enum Part {
    Source(u64, Stream),
    Bytes(Vec<u8>),
    Zero(u64),
    Stored(Vec<u32>),
}

impl Part {
    pub(super) fn len(&self) -> u64 {
        match self {
            Self::Source(n, _) | Self::Zero(n) => *n,
            Self::Bytes(b) => b.len() as u64,
            Self::Stored(ids) => ids.len() as u64 * BLOCK as u64,
        }
    }

    fn read_at(&self, offset: u64, dst: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Source(_, s) => s.read_at(offset, dst)?,
            Self::Bytes(b) => {
                let pos = offset as usize;
                dst.copy_from_slice(&b[pos..pos + dst.len()]);
            }
            Self::Zero(_) => dst.fill(0),
            Self::Stored(_) => return Err(invalid("NX block already written")),
        }
        Ok(())
    }
}

#[derive(Default)]
struct Image {
    len: u64,
    parts: Vec<Part>,
    index: usize,
    offset: u64,
}

impl Image {
    fn bytes(data: Vec<u8>) -> Self {
        Self {
            len: data.len() as u64,
            parts: vec![Part::Bytes(data)],
            ..Default::default()
        }
    }
    fn push(&mut self, part: Part) {
        self.len += part.len();
        self.parts.push(part);
    }
    fn append(&mut self, mut tail: Self) {
        self.len += tail.len;
        self.parts.append(&mut tail.parts);
    }
    fn align(&mut self, unit: u64) {
        let end = self.len.next_multiple_of(unit);
        if end != self.len {
            self.push(Part::Zero(end - self.len));
        }
    }
    // Section hashes have their own block origin. Keep the two unaligned
    // edges for later and emit the interior directly at NX block boundaries.
    fn stage(
        &mut self,
        start: u64,
        padded: bool,
        out: &mut Output,
        main: Option<u64>,
        build: &mut Option<Digest32>,
    ) -> io::Result<Vec<u8>> {
        let head = (start.next_multiple_of(BLOCK as u64) - start).min(self.len) as usize;
        let mut first = Vec::with_capacity(head);
        let mut pending = Vec::with_capacity(BLOCK);
        let mut ids = Vec::with_capacity(((self.len - head as u64) / BLOCK as u64) as usize);
        let mut nso = [0; 96];
        let mut pos = 0u64;
        let parallel = out.worker.zip(out.probe).filter(|_| {
            padded
                && self.len >= 1 << 20
                && self.parts.iter().any(|p| matches!(p, Part::Source(..)))
        });
        let visit = |mut chunk: &[u8]| -> io::Result<()> {
            if let Some(at) = main {
                let lo = pos.max(at);
                let hi = (pos + chunk.len() as u64).min(at + 96);
                if hi > lo {
                    nso[(lo - at) as usize..(hi - at) as usize]
                        .copy_from_slice(&chunk[(lo - pos) as usize..(hi - pos) as usize]);
                }
            }
            pos += chunk.len() as u64;
            let n = (head - first.len()).min(chunk.len());
            first.extend_from_slice(&chunk[..n]);
            chunk = &chunk[n..];
            while !chunk.is_empty() {
                let n = (BLOCK - pending.len()).min(chunk.len());
                pending.extend_from_slice(&chunk[..n]);
                chunk = &chunk[n..];
                if pending.len() == BLOCK {
                    ids.push(out.stage_block(&pending)?);
                    pending.clear();
                }
            }
            Ok(())
        };
        let table = if let Some((worker, probe)) = parallel {
            let (hashes, digests) = super::pipeline::stream(&self.parts, worker, probe, visit)?;
            out.digests = digests;
            hashes
        } else {
            self.hashes(padded, visit)?
        };
        if &nso[..4] == b"NSO0" {
            *build = Some(nso[64..].try_into().unwrap());
        }
        self.parts = vec![Part::Bytes(first), Part::Stored(ids), Part::Bytes(pending)];
        Ok(table)
    }
    fn hashes(
        &mut self,
        padded: bool,
        mut visit: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<Vec<u8>> {
        let mut buf = vec![0; BLOCK];
        let mut hashes = Vec::with_capacity(self.len.div_ceil(BLOCK as u64) as usize * 32);
        let mut left = self.len;
        while left > 0 {
            let n = left.min(BLOCK as u64) as usize;
            self.read_exact(&mut buf[..n])?;
            visit(&buf[..n])?;
            let data = if padded {
                buf[n..].fill(0);
                &buf[..]
            } else {
                &buf[..n]
            };
            hashes.extend_from_slice(&Sha256::digest(data));
            left -= n as u64;
        }
        self.index = 0;
        self.offset = 0;
        Ok(hashes)
    }
}

impl Read for Image {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let mut done = 0;
        while done < dst.len() && self.index < self.parts.len() {
            let part = &self.parts[self.index];
            let n = (part.len() - self.offset).min((dst.len() - done) as u64) as usize;
            if n != 0 {
                part.read_at(self.offset, &mut dst[done..done + n])?;
                done += n;
                self.offset += n as u64;
            }
            if self.offset == part.len() {
                self.index += 1;
                self.offset = 0;
            }
        }
        Ok(done)
    }
}

struct Section {
    header: [u8; 512],
    body: Image,
}

fn layout(files: &Files) -> io::Result<Vec<(&str, u64)>> {
    // Even if every path component needs a separate directory, both
    // metadata tables must fit the reader's 512 MiB limit and u32 offsets.
    let mut budget = 512usize << 20;
    let mut sizes = Vec::with_capacity(files.len());
    for (name, file) in files {
        budget = budget
            .checked_sub(name.len() + 36 * (1 + name.matches('/').count()))
            .ok_or_else(|| invalid("NX filesystem metadata too large"))?;
        sizes.push((name.as_str(), file.len()));
    }
    Ok(sizes)
}

fn pfs(files: Files, out: &mut Output, build: &mut Option<Digest32>) -> io::Result<Section> {
    let mut data = Image::bytes(pfs0_header(&layout(&files)?));
    let mut main = None;
    for (name, file) in files {
        if name == "main" && file.len() >= 96 {
            main = Some(data.len);
        }
        data.push(file);
    }
    // PartitionFS is always the first section. Its hash table has
    // one unpadded digest per data block and occupies whole sectors.
    let start = 0xc00 + (data.len.div_ceil(BLOCK as u64) * 32).next_multiple_of(SECTOR);
    let table = data.stage(start, false, out, main, build)?;
    let mut header = [0; 512];
    header[..5].copy_from_slice(&[2, 0, 1, 2, 1]);
    header[8..40].copy_from_slice(&Sha256::digest(&table));
    put32(&mut header, 0x28, BLOCK as u32);
    put32(&mut header, 0x2c, 2);
    put64(&mut header, 0x38, table.len() as u64);
    let mut body = Image::bytes(table);
    body.align(SECTOR);
    put64(&mut header, 0x40, body.len);
    put64(&mut header, 0x48, data.len);
    body.append(data);
    Ok(Section { header, body })
}

fn romfs(mut files: Files, start: u64, out: &mut Output) -> io::Result<Section> {
    // Only equal-size files can be duplicates. Align large candidates to
    // the NCA block grid so identical interiors can share physical blocks.
    // The block store still compares the entire payload before sharing.
    let sizes = layout(&files)?;
    let mut counts = std::collections::HashMap::new();
    for &(_, size) in &sizes {
        if size >= (2 * BLOCK) as u64 {
            *counts.entry(size).or_insert(0usize) += 1;
        }
    }
    let (prefix, order) = romfs_layout_aligned(&sizes, start, |size| {
        if counts.get(&size).is_some_and(|&n| n > 1) {
            BLOCK as u64
        } else {
            16
        }
    });
    if order.len() != files.len() {
        return Err(invalid("duplicate NX RomFS entry"));
    }
    let mut data = Image::bytes(prefix);
    for (i, at) in order {
        if data.len < at {
            data.push(Part::Zero(at - data.len));
        }
        data.push(std::mem::replace(&mut files[i].1, Part::Zero(0)));
    }
    // Every IVFC hash level takes a whole number of NX blocks, so
    // the data has the same alignment as the section itself.
    let table = data.stage(start, true, out, None, &mut None)?;
    ivfc(data, table)
}

fn ivfc(data: Image, table: Vec<u8>) -> io::Result<Section> {
    // IVFC hashes zero-extended blocks, including at each intermediate
    // level. The master digest covers one block of the highest hash table.
    let mut levels = vec![data, Image::bytes(table)];
    let master = loop {
        let hashes = levels.last_mut().unwrap().hashes(true, |_| Ok(()))?;
        if hashes.len() == 32 {
            break hashes;
        }
        if levels.len() == 6 {
            return Err(invalid("NX IVFC level overflow"));
        }
        levels.push(Image::bytes(hashes));
    };
    let mut header = [0; 512];
    header[..5].copy_from_slice(&[2, 0, 0, 3, 1]);
    let h = &mut header[8..];
    h[..4].copy_from_slice(b"IVFC");
    put32(h, 4, 0x20000);
    put32(h, 8, 32);
    put32(h, 12, levels.len() as u32 + 1);
    h[0xc0..0xe0].copy_from_slice(&master);
    let mut body = Image::default();
    for (i, level) in levels.into_iter().rev().enumerate() {
        body.align(BLOCK as u64);
        let at = 16 + 24 * i;
        put64(h, at, body.len);
        put64(h, at + 8, level.len);
        put32(h, at + 16, BLOCK.ilog2());
        body.append(level);
    }
    Ok(Section { header, body })
}

fn content(out: &mut Output, kind: u8, id: u64, sections: Vec<Section>) -> io::Result<Member> {
    let mut header = vec![0; 0xc00];
    header[0x200..0x204].copy_from_slice(b"DNCA");
    header[0x205] = kind;
    put64(&mut header, 0x210, id);
    let mut data = Image::default();
    for (i, section) in sections.into_iter().enumerate() {
        let start = 0xc00 + data.len;
        data.append(section.body);
        data.align(SECTOR);
        let end = 0xc00 + data.len;
        if end >= 1 << 40 {
            return Err(invalid("NX content exceeds CNMT size field"));
        }
        put32(&mut header, 0x240 + i * 16, (start / SECTOR) as u32);
        put32(&mut header, 0x244 + i * 16, (end / SECTOR) as u32);
        let off = 0x400 + i * 512;
        header[off..off + 512].copy_from_slice(&section.header);
        let off = 0x280 + i * 32;
        header[off..off + 32].copy_from_slice(&Sha256::digest(&section.header));
    }
    put64(&mut header, 0x208, 0xc00 + data.len);
    let mut image = Image::bytes(header);
    image.append(data);
    // The NCA digest includes the header, which was unknown until
    // the last section hash was computed. Use retained frames first.
    let mut hash = Sha256::new();
    let mut refs = Vec::with_capacity(image.len.div_ceil(BLOCK as u64) as usize);
    let mut buf = vec![0; BLOCK];
    let mut used = 0;
    for part in image.parts {
        if let Part::Stored(ids) = part {
            if !ids.is_empty() && used != 0 {
                return Err(invalid("misaligned native NX blocks"));
            }
            out.hash_blocks(&ids, &mut hash)?;
            refs.extend(ids);
        } else {
            let mut offset = 0;
            while offset < part.len() {
                let n = (BLOCK - used).min((part.len() - offset) as usize);
                part.read_at(offset, &mut buf[used..used + n])?;
                offset += n as u64;
                used += n;
                if used == BLOCK {
                    hash.update(&buf);
                    refs.push(out.store(&buf)?);
                    used = 0;
                }
            }
        }
    }
    if used != 0 {
        hash.update(&buf[..used]);
        refs.push(out.store(&buf[..used])?);
    }
    let digest: Digest32 = hash.finalize();
    out.finish_content();
    let id: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    let suffix = if kind == 1 { ".cnmt.nca" } else { ".nca" };
    Ok(Member {
        name: format!("{id}{suffix}"),
        size: image.len,
        digest,
        refs,
    })
}

pub(super) fn snapshot(
    out: &mut Output,
    app: u64,
    pkg: &Package,
    trees: Trees,
    control: Files,
) -> io::Result<(Id, Option<Digest32>)> {
    let (name, title, related, ext) = match pkg.kind {
        0 => ("Application", app, app | 0x800, 0x10),
        1 => ("Patch", app | 0x800, app, 0x18),
        2 => ("AddOnContent", pkg.tid, app, 0x18),
        _ => return Err(invalid("unknown NX title type")),
    };
    let mut build_id = None;
    let mut sections = Vec::new();
    let dlc = pkg.kind == 2;
    let program = if dlc { pkg.tid } else { pkg.tid & !0x800 };
    let index = if dlc { 0 } else { (program & 15) as u8 };
    if !dlc {
        if !trees.exefs.iter().any(|(path, _)| path == "main.npdm") {
            return Err(invalid("native NX requires main.npdm in ExeFS"));
        }
        sections.push(pfs(trees.exefs, out, &mut build_id)?);
    } else if !trees.exefs.is_empty() || !trees.has_romfs {
        return Err(invalid("expected a RomFS-only DLC package"));
    }
    if trees.has_romfs {
        let start = 0xc00
            + sections
                .first()
                .map_or(0, |s| s.body.len.next_multiple_of(SECTOR));
        sections.push(romfs(trees.romfs, start, out)?);
    }

    let (kind, record) = if dlc { (4, 2) } else { (0, 1) };
    let mut contents = vec![(record, content(out, kind, program, sections)?)];
    if !control.is_empty() {
        let ctl = romfs(control, 0xc00, out)?;
        contents.push((3, content(out, 2, program, vec![ctl])?));
    }
    let mut cnmt = vec![0; 0x20 + ext];
    put64(&mut cnmt, 0, title);
    put32(&mut cnmt, 8, pkg.version);
    cnmt[12] = 0x80 + pkg.kind as u8;
    cnmt[14] = ext as u8;
    cnmt[16] = contents.len() as u8;
    put64(&mut cnmt, 0x20, related);
    let mut entries = Vec::new();
    for (record, content) in contents {
        cnmt.extend_from_slice(&content.digest);
        cnmt.extend_from_slice(&content.digest[..16]);
        cnmt.extend_from_slice(&content.size.to_le_bytes()[..6]);
        cnmt.extend_from_slice(&[record, index]);
        entries.push(content);
    }
    cnmt.extend_from_slice(&Sha256::digest(&cnmt));
    let file = (format!("{name}_{title:016x}.cnmt"), Part::Bytes(cnmt));
    let section = pfs(vec![file], out, &mut None)?;
    let meta = content(out, 1, title, vec![section])?;
    let cid = meta.digest[..16].try_into().unwrap();
    entries.push(meta);
    if out.snapshots.insert(cid, entries).is_some() {
        return Err(invalid("duplicate NX snapshot content"));
    }
    Ok((cid, build_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ivfc_spans_multiple_hash_blocks_without_buffering_the_payload() {
        // The final data block requires one more digest than fits in a
        // single hash block. Only the synthetic zero span represents it.
        let size = (BLOCK * (BLOCK / 32)) as u64 + 1;
        let mut data = Image::default();
        data.push(Part::Zero(size));
        let table = data.hashes(true, |_| Ok(())).unwrap();
        let mut sec = ivfc(data, table).unwrap();
        let h = &sec.header[8..];
        assert_eq!(u32::from_le_bytes(h[12..16].try_into().unwrap()), 4);
        let mut top = vec![0; BLOCK];
        sec.body.read_exact(&mut top).unwrap();
        assert_eq!(Sha256::digest(&top)[..], h[0xc0..0xe0]);
        for expected in top[..64].chunks_exact(32) {
            let mut child = vec![0; BLOCK];
            sec.body.read_exact(&mut child).unwrap();
            assert_eq!(&Sha256::digest(&child)[..], expected);
        }
    }
}
