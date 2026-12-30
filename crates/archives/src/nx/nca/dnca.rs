// SPDX-License-Identifier: GPL-3.0-only
//! Plain DNCA sections in NXFormat archives. These carry no encrypted
//! sections. A plaintext patch still has a BKTR relocation table.
use super::super::sha256_raw::sha256;
use super::*;

impl Nca {
    /// Open only plaintext, header-checked DNCA content, with no key material.
    pub fn open_dnca(id: String, file: Arc<dyn ReadAt>) -> Result<Self> {
        let size = file.len();
        let mut hdr = Box::new([0; 0xc00]);
        file.read_at(0, &mut hdr[..])?;
        if &hdr[0x200..0x204] != b"DNCA" || u64le(&hdr[..], 0x208) != size {
            return Err(NxError(format!("{id}: expected a complete DNCA")));
        }
        let mut sections: [Option<Section>; 4] = Default::default();
        for i in 0..4 {
            let at = 0x240 + i * 16;
            let off = u64::from(u32le(&hdr[..], at)) * 512;
            let end = u64::from(u32le(&hdr[..], at + 4)) * 512;
            if off == 0 && end == 0 {
                continue;
            }
            let h = &hdr[0x400 + i * 512..0x600 + i * 512];
            if off < 0xc00
                || end <= off
                || end > size
                || sections
                    .iter()
                    .flatten()
                    .any(|s| s.off < end && off < s.off + s.size)
                || h[..2] != [2, 0]
                || h[4] != CRYPT_NONE
                || sha256(h)[..] != hdr[0x280 + i * 32..0x2a0 + i * 32]
            {
                return Err(NxError(format!(
                    "{id}: invalid or encrypted DNCA section {i}"
                )));
            }
            if h[0x148..0x178].iter().any(|&v| v != 0) || h[5] > 1 {
                return Err(NxError(format!("{id}: unsupported DNCA storage")));
            }
            let compressed = h[0x178..0x1a0].iter().any(|&b| b != 0);
            if compressed && (&h[0x188..0x18c] != b"BKTR" || u32le(h, 0x18c) != 1) {
                return Err(NxError(format!("{id}: bad compression header")));
            }
            let data_off = match (h[2], h[3]) {
                (FS_PFS0, 2) if u32le(h, 0x2c) == 2 => u64le(h, 0x40),
                (FS_ROMFS, 3) if &h[8..12] == b"IVFC" && (2..=7).contains(&u32le(h, 20)) => {
                    u64le(h, 0x18 + (u32le(h, 20) as usize - 2) * 0x18)
                }
                _ => return Err(NxError(format!("{id}: unsupported DNCA filesystem {i}"))),
            };
            sections[i] = Some(Section {
                fs_type: h[2],
                hash_type: h[3],
                crypt_type: CRYPT_NONE,
                off,
                size: end - off,
                ctr: [0; 16],
                data_off,
                sparse: None,
                compressed,
                comp: None,
                bktr: None,
                check: None,
            });
        }
        Ok(Self {
            id,
            file,
            base_off: 0,
            size,
            content_type: hdr[0x205],
            title_id: u64le(&hdr[..], 0x210),
            hdr,
            key_gen: 0,
            has_rights: false,
            key: None,
            key_why: "plaintext DNCA".into(),
            sections,
            base: None,
        })
    }

    /// Validate and connect the plaintext mappings before preparing LZ4.
    /// The base's raw section is the origin of base ranges, even when the
    /// resulting virtual image has its own compression table.
    pub fn prepare_dnca(&mut self, sec: usize, base: Option<(Nca, usize)>) -> Result<()> {
        let s = self.sec(sec)?;
        let h = self.fh(sec);
        if &self.hdr[0x200..0x204] != b"DNCA" || s.crypt_type != CRYPT_NONE {
            return Err(NxError("expected plaintext DNCA section".into()));
        }
        let bad = || NxError("invalid DNCA relocation table".into());
        if h[0x100..0x140].iter().any(|&b| b != 0) {
            let (at, len) = (u64le(h, 0x100), u64le(h, 0x108));
            if s.fs_type != FS_ROMFS
                || &h[0x110..0x114] != b"BKTR"
                || u32le(h, 0x114) != 1
                || !(0x8000..=0x4000 * 0x7ff).contains(&len)
                || at.checked_add(len).is_none_or(|e| e > s.size)
            {
                return Err(bad());
            }
            let mut table = vec![0; len as usize];
            self.plain_read(sec, at, &mut table)?;
            let buckets = u32le(&table, 4) as usize;
            if buckets > 0x3ff0 / 8 || (buckets + 1) * 0x4000 != table.len() {
                return Err(bad());
            }
            let r = Self::relocs(&table).map_err(|_| bad())?;
            if r.is_empty() || r.len() != u32le(h, 0x118) as usize {
                return Err(bad());
            }
            let mut next = 0;
            for (i, x) in r.iter().enumerate() {
                if x.seq as usize != i || x.virt != next || x.end <= x.virt {
                    return Err(bad());
                }
                let limit = match x.patch {
                    1 => at,
                    0 => {
                        let (n, b) = base
                            .as_ref()
                            .ok_or_else(|| NxError("BKTR needs its exact base RomFS".into()))?;
                        let orig = n.sec(*b)?;
                        if orig.fs_type != FS_ROMFS
                            || orig.crypt_type != CRYPT_NONE
                            || n.fh(*b)[0x100..0x140].iter().any(|&b| b != 0)
                        {
                            return Err(bad());
                        }
                        orig.size
                    }
                    _ => return Err(bad()),
                };
                if x.phys.checked_add(x.end - x.virt).is_none_or(|e| e > limit) {
                    return Err(bad());
                }
                next = x.end;
            }
            if next != u64le(&table, 8) {
                return Err(bad());
            }
            self.sections[sec].as_mut().unwrap().bktr = Some(Bktr {
                r,
                s: Vec::new(),
                total: next,
            });
            self.base = base.map(|(n, i)| (sec, Arc::new(n), i));
        }
        let end = self.dnca_data_end(sec)?;
        if end <= self.sec(sec)?.data_off || end > self.read_end(sec)? {
            return Err(NxError("DNCA filesystem exceeds its section".into()));
        }
        self.prepare(sec)
    }

    /// End of the actual filesystem, excluding sector padding and tables.
    pub fn dnca_data_end(&self, sec: usize) -> Result<u64> {
        let s = self.sec(sec)?;
        let h = self.fh(sec);
        if &self.hdr[0x200..0x204] != b"DNCA" {
            return Err(NxError("expected DNCA".into()));
        }
        if s.comp.is_some() {
            return self.read_end(sec);
        }
        let len = match s.fs_type {
            FS_PFS0 => u64le(h, 0x48),
            _ => u64le(h, 0x20 + (u32le(h, 20) as usize - 2) * 0x18),
        };
        s.data_off
            .checked_add(len)
            .ok_or_else(|| NxError("DNCA data size overflow".into()))
    }

    /// A flattened sparse base can supply RomFS blocks but no standalone ExeFS.
    pub fn sparse_executable(&self) -> bool {
        self.sections.iter().enumerate().any(|(i, s)| {
            s.as_ref()
                .is_some_and(|s| s.fs_type == FS_PFS0 && &self.fh(i)[0x1d0..0x1d4] == b"DSPF")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(crypt: u8) -> Vec<u8> {
        let mut data = vec![0; 0xe00];
        data[0x200..0x204].copy_from_slice(b"DNCA");
        data[0x208..0x210].copy_from_slice(&0xe00u64.to_le_bytes());
        data[0x240] = 6;
        data[0x244] = 7;
        data[0x400..0x405].copy_from_slice(&[2, 0, FS_PFS0, 2, crypt]);
        data[0x42c] = 2;
        data[0x448] = 64;
        let digest = sha256(&data[0x400..0x600]);
        data[0x280..0x2a0].copy_from_slice(&digest);
        data
    }

    #[test]
    fn only_complete_plaintext_sections_open() {
        let open = |bytes: Vec<u8>| Nca::open_dnca("fixture".into(), Arc::new(bytes));
        let mut good = open(image(CRYPT_NONE)).unwrap();
        good.prepare_dnca(0, None).unwrap();
        assert_eq!(good.dnca_data_end(0).unwrap(), 64);
        assert!(open(image(CRYPT_CTR)).is_err());
        for offset in [0x200, 0x208, 0x244, 0x280, 0x448] {
            let mut bad = image(CRYPT_NONE);
            bad[offset] ^= 1;
            assert!(open(bad).is_err());
        }
    }
}
