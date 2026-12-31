use super::{Entry, NONE, invalid, region, row, rows, span, u32_at, u64_at};
use archives::sha256_raw::sha256;
use std::{collections::HashSet, fs::File, io};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SnapshotType {
    Base,
    Update,
    Dlc,
    StandaloneUpdate,
}

#[derive(Default)]
pub struct Display {
    pub title: Option<String>,
    pub publisher: Option<String>,
    pub icon: Option<Vec<u8>>,
    pub nacp: Option<Vec<u8>>,
}

pub struct Snapshot {
    pub snapshot_type: SnapshotType,
    pub numeric_version: u32,
    pub program_id: Option<u64>,
    pub addon_title_id: Option<u64>,
    pub build_id: Option<[u8; 32]>,
    pub identity: [u8; 32],
    pub base: Option<[u8; 32]>,
    pub display: Display,
    pub files: Vec<Entry>,
    pub(crate) hashes: Vec<(u64, u64, [u8; 32])>,
    pub(super) content: [u8; 16],
    pub(super) root: u32,
    pub(super) size: u64,
}
impl Snapshot {
    pub fn content_id(&self) -> Option<[u8; 16]> {
        (self.addon_title_id.is_none() && self.content != [0; 16]).then_some(self.content)
    }
}

struct Media<'a> {
    file: &'a File,
    off: u64,
    size: u64,
    rows: Vec<u8>,
    strings: &'a [u8],
    budget: u64,
}
impl Media<'_> {
    fn read(&mut self, id: u32, types: &[u8]) -> io::Result<Option<Vec<u8>>> {
        if id == NONE {
            return Ok(None);
        }
        let m = row(&self.rows, id, 64)?;
        let n = u64_at(m, 4);
        let at = u64_at(m, 20);
        if !types.contains(&m[0])
            || m[1..4] != [0; 3]
            || n == 0
            || n != u64_at(m, 12)
            || at % 16 != 0
            || at < 32 + self.rows.len() as u64
            || at.checked_add(n).is_none_or(|end| end > self.size)
        {
            return Err(invalid("invalid NX media"));
        }
        self.budget = self
            .budget
            .checked_sub(n)
            .ok_or_else(|| invalid("NX display data exceeds mount budget"))?;
        let data = region(self.file, self.off + at, n, 8 << 20)?;
        if sha256(&data)[..] != m[28..60] {
            return Err(invalid("damaged NX media"));
        }
        Ok(Some(data))
    }
    fn text(&self, r: &[u8], i: usize) -> io::Result<Option<String>> {
        let (at, n) = (u32_at(r, i), u32_at(r, i + 4));
        if at == NONE && n == 0 {
            return Ok(None);
        }
        if n > 4096 {
            return Err(invalid("NX display string too long"));
        }
        let s = std::str::from_utf8(span(self.strings, at.into(), n.into())?).map_err(invalid)?;
        if s.contains('\0') {
            return Err(invalid("invalid NX text"));
        }
        Ok(Some(s.into()))
    }
    fn display(&mut self, r: &[u8], nacp: usize) -> io::Result<Display> {
        Ok(Display {
            title: self.text(r, 0)?,
            publisher: self.text(r, 8)?,
            icon: self.read(u32_at(r, 16), &[1, 2])?,
            nacp: self.read(u32_at(r, nacp), &[4])?,
        })
    }
}

pub(super) fn parse(f: &File, h: &[u8], cat: &[u8]) -> io::Result<(u64, u8, Vec<Snapshot>)> {
    if &cat[..8] != b"NXCT\x01\0\x80\0"
        || u64_at(cat, 8) != cat.len() as u64
        || u32_at(cat, 20) != 1
        || !(1..=65536).contains(&u32_at(cat, 28))
    {
        return Err(invalid("expected one NX application"));
    }
    let app = rows(cat, 48, 20, 80)?;
    let app_id = u64_at(app, 0);
    let platform = app[8];
    if !matches!(platform, 1 | 2) {
        return Err(invalid("unknown NX platform"));
    }
    let programs = rows(cat, 56, 24, 64)?;
    let deps = rows(cat, 80, 36, 56)?;
    let mut snapshots = Vec::new();
    let mut identities = HashSet::new();
    for s in rows(cat, 64, 28, 120)?.chunks_exact(120) {
        let program = u32_at(s, 0);
        let program_id = if program == NONE {
            None
        } else {
            Some(u64_at(row(programs, program, 64)?, 0))
        };
        let snapshot_type = match s[4] {
            0 => SnapshotType::Base,
            1 => SnapshotType::Update,
            2 => SnapshotType::Dlc,
            3 => SnapshotType::StandaloneUpdate,
            _ => return Err(invalid("unknown NX snapshot type")),
        };
        if s[5] & !3 != 0
            || (snapshot_type != SnapshotType::Dlc && (program_id.is_none() || s[5] & 2 != 0))
        {
            return Err(invalid("invalid NX snapshot flags"));
        }
        let mut base = None;
        let count = u32_at(s, 52);
        if count > 0 {
            for dep in
                span(deps, u64::from(u32_at(s, 48)) * 56, u64::from(count) * 56)?.chunks_exact(56)
            {
                if dep[0] == 1 && base.replace(dep[20..52].try_into().unwrap()).is_some() {
                    return Err(invalid("ambiguous NX base dependency"));
                }
            }
        }
        let identity = s[56..88].try_into().unwrap();
        if !identities.insert(identity) {
            return Err(invalid("duplicate NX snapshot"));
        }
        snapshots.push(Snapshot {
            snapshot_type,
            program_id,
            identity,
            base,
            numeric_version: u32_at(s, 8),
            root: u32_at(s, 12),
            size: u64_at(s, 16),
            content: s[32..48].try_into().unwrap(),
            addon_title_id: (s[5] & 2 != 0).then(|| u64_at(s, 32)),
            build_id: (s[5] & 1 != 0).then(|| s[88..120].try_into().unwrap()),
            display: Display::default(),
            hashes: Vec::new(),
            files: vec![],
        });
    }
    if snapshots
        .iter()
        .any(|s| s.base.is_some_and(|id| !identities.contains(&id)))
    {
        return Err(invalid("missing NX base"));
    }
    let (off, size) = (u64_at(h, 40), u64_at(h, 48));
    let records = if size == 0 {
        vec![]
    } else {
        let head = region(f, off, 32, 32)?;
        let n = u64::from(u32_at(&head, 16)) * 64;
        if &head[..8] != b"NXMD\x01\0\x20\0"
            || u64_at(&head, 8) != size
            || 32 + n > size
            || u32_at(&head, 20) != 64
            || u32_at(&head, 24) != 32
        {
            return Err(invalid("invalid NX media table"));
        }
        region(f, off + 32, n, 4 << 20)?
    };
    let mut media = Media {
        file: f,
        off,
        size,
        rows: records,
        strings: span(cat, u64_at(cat, 96), u64_at(cat, 104))?,
        budget: 32 << 20,
    };
    let mut used = HashSet::new();
    let mut attach = |id: u32, display| {
        if !used.insert(id) {
            return Err(invalid("duplicate NX display history"));
        }
        snapshots
            .get_mut(id as usize)
            .ok_or_else(|| invalid("invalid NX metadata owner"))?
            .display = display;
        Ok(())
    };
    if u32_at(app, 68) != NONE {
        attach(u32_at(app, 68), media.display(&app[28..], 28)?)?
    }
    let mut hints = None;
    for ext in rows(cat, 88, 40, 32)?.chunks_exact(32) {
        let data = span(cat, u64_at(ext, 16), u64_at(ext, 24))?;
        match u32_at(ext, 0) {
            0x10004 => {
                if data.len() < 24 || &data[..8] != b"NXSM\x01\0\x18\0" {
                    return Err(invalid("bad NX display history"));
                }
                for r in span(data, 24, u64::from(u32_at(data, 8)) * 48)?.chunks_exact(48) {
                    attach(u32_at(r, 0), media.display(&r[4..], 20)?)?;
                }
            }
            super::FILE_HASHES => {
                if u32_at(ext, 4) != 0
                    || u32_at(ext, 8) != 1
                    || u32_at(ext, 12) != 0
                    || hints.replace(data).is_some()
                {
                    return Err(invalid("invalid NX file hash owner"));
                }
            }
            // Execution metadata and optional reconstruction data do not alter a mounted file.
            0x10005..=0x10009 => {}
            _ if u32_at(ext, 4) != 0 => return Err(invalid("unknown required NX extension")),
            _ => {}
        }
    }
    // Optional SHA-256 hints for logical files in self-contained native
    // snapshots. Reject malformed records and never apply to a different NCA.
    if let Some(data) = hints {
        if !(16..=8 << 20).contains(&data.len()) || &data[..8] != b"PNFH\x01\0\x10\0" {
            return Err(invalid("invalid NX file hash extension"));
        }
        let mut data = &data[16..];
        while !data.is_empty() {
            if data.len() < 24 {
                return Err(invalid("short NX file hash table"));
            }
            let snap = snapshots
                .get_mut(u32_at(data, 0) as usize)
                .ok_or_else(|| invalid("invalid NX hash owner"))?;
            let n = u32_at(data, 4) as usize;
            if n == 0
                || n > (data.len() - 24) / 48
                || snap.content != data[8..24]
                || !snap.hashes.is_empty()
            {
                return Err(invalid("invalid NX file hash table"));
            }
            let mut end = 0;
            for row in data[24..24 + n * 48].chunks_exact(48) {
                let (start, size) = (u64_at(row, 0), u64_at(row, 8));
                end = start
                    .checked_add(size)
                    .filter(|_| size > 0 && start >= end)
                    .ok_or_else(|| invalid("invalid NX file hash extent"))?;
                snap.hashes
                    .push((start, size, row[16..].try_into().unwrap()));
            }
            data = &data[24 + n * 48..];
        }
    }
    // Only extracted trees are platform-independent. The native content
    // association rules in native.rs are specific to Switch 1.
    if platform == 2 && snapshots.iter().any(|s| s.content_id().is_some()) {
        return Err(invalid("native Switch 2 NX content is unsupported"));
    }
    Ok((app_id, platform, snapshots))
}
