// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// The files of a dump: an NSP (PFS0), an XCI (the root HFS0 and the game's secure partition), or one bare NCA; and the title keys of its common
// tickets.

use super::crypto::Aes128Key;
use super::crypto::xts_decrypt;
use super::keys::{Keys, TitleKey};
use super::read_at::{FileAt, ReadAt, os_text, u32le, u64le};
use super::{NxError, Result};
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Nsp,
    Xci,
    BareNca,
}

/// A file of the container: its name and where its bytes are in the container's file
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub off: u64,
    pub size: u64,
}

pub struct Container {
    pub path: String,
    pub file: Arc<dyn ReadAt>,
    pub kind: Kind,
    pub entries: Vec<Entry>,
    pub tickets: Vec<TitleKey>,
    /// personalized tickets passed over (their title key is wrapped for one console): counted, so a missing title key can say why
    pub personal: usize,
}

/// A PFS0 (entries of 0x18) or HFS0 (0x40) header at `off`: the entries, offsets made absolute, and where the data begins
fn read_fs0(f: &dyn ReadAt, path: &str, off: u64, hfs: bool) -> Result<(Vec<Entry>, u64)> {
    let (magic, es) = if hfs {
        ("HFS0", 0x40usize)
    } else {
        ("PFS0", 0x18usize)
    };
    let mut h = [0u8; 0x10];
    f.read_at(off, &mut h)?;
    if &h[..4] != magic.as_bytes() {
        return Err(NxError(format!("{path}: no {magic} header at {off}")));
    }
    let (n, ss) = (u32le(&h, 4) as usize, u32le(&h, 8) as usize);
    if n > 100_000 || ss > 64 << 20 {
        return Err(NxError(format!("{path}: bad {magic} header")));
    }
    let mut tab = vec![0u8; es * n + ss];
    let past = || NxError(format!("{path}: bad {magic} header"));
    f.read_at(off.checked_add(0x10).ok_or_else(past)?, &mut tab)?;
    let strings = &tab[es * n..];
    let data = (off + 0x10)
        .checked_add((es * n + ss) as u64)
        .ok_or_else(past)?;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let e = &tab[es * i..es * (i + 1)];
        let no = u32le(e, 0x10) as usize;
        if no >= ss {
            return Err(NxError(format!("{path}: entry name out of range")));
        }
        let name = &strings[no..];
        let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
        out.push(Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            off: data.checked_add(u64le(e, 0)).ok_or_else(past)?,
            size: u64le(e, 8),
        });
    }
    Ok((out, data))
}

/// The title keys of the common tickets among the entries, and how many personalized ones were passed over
fn load_tickets(f: &dyn ReadAt, entries: &[Entry]) -> (Vec<TitleKey>, usize) {
    let (mut keys, mut personal) = (Vec::new(), 0);
    for e in entries
        .iter()
        .filter(|e| e.name.ends_with(".tik") && (0x2C0..=0x4000).contains(&e.size))
    {
        let mut t = vec![0u8; e.size as usize];
        if f.read_at(e.off, &mut t).is_err() {
            continue;
        }
        let body = match u32le(&t, 0) {
            0x10000 => 0x240,
            0x10004 | 0x10001 => 0x140,
            0x10005 | 0x10002 => 0x80,
            0x10003 => 0x60,
            _ => 0x140,
        };
        if body + 0x170 > t.len() {
            continue;
        }
        if t[body + 0x141] == 0 {
            // a common ticket: the title key block holds the key in the clear
            keys.push(TitleKey {
                key: t[body + 0x40..body + 0x50].try_into().unwrap(),
                rights: t[body + 0x160..body + 0x170].try_into().unwrap(),
            });
        } else {
            personal += 1;
        }
    }
    (keys, personal)
}

/// A dump's file, or why it cannot be read
pub fn open_file(path: &Path) -> Result<FileAt> {
    FileAt::open(path).map_err(|e| {
        NxError(if e.raw_os_error().is_some() {
            format!("cannot open {}: {}", path.display(), os_text(&e))
        } else {
            format!("{} is not a file", path.display())
        })
    })
}

/// The file name in a path: messages start with it, and the app's cards name it to the player
pub fn leaf(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

impl Container {
    pub fn open(path: &Path, keys: &Keys) -> Result<Self> {
        Self::from_reader(path.display().to_string(), Arc::new(open_file(path)?), keys)
    }

    /// The container in `file`, named `path` in messages
    pub fn from_reader(path: String, file: Arc<dyn ReadAt>, keys: &Keys) -> Result<Self> {
        if file.len() < 0x400 {
            return Err(NxError(format!("{path}: too small")));
        }
        let mut h = [0u8; 0x400];
        file.read_at(0, &mut h)?;
        let (kind, entries) = if &h[..4] == b"PFS0" {
            (Kind::Nsp, read_fs0(&*file, &path, 0, false)?.0)
        } else if &h[0x100..0x104] == b"HEAD" {
            // XCI: the root HFS0 at hfs0_offset, its partitions update, normal, secure and logo. The game is in secure, on every card and in an XCI made
            // from an NSP. The others hold the system update and, on some cards, a second meta NCA and the icon NCA under secure's names: they are not
            // opened, as one that did not read as an NCA failed the whole XCI (GitHub issue #280). Without a secure partition, every one but update
            let (root, _) = read_fs0(&*file, &path, u64le(&h, 0x130), true)?;
            let secure = root.iter().rposition(|e| e.name == "secure");
            let mut entries = Vec::new();
            for (i, e) in root.iter().enumerate() {
                if secure.map_or(e.name == "update", |s| s != i) {
                    continue;
                }
                entries.extend(read_fs0(&*file, &path, e.off, true)?.0);
            }
            (Kind::Xci, entries)
        } else if &h[0x200..0x204] == b"NCA3" || &h[0x200..0x204] == b"NCA2" {
            (
                Kind::BareNca,
                vec![Entry {
                    name: "nca".into(),
                    off: 0,
                    size: file.len(),
                }],
            )
        } else {
            // an NCA is encrypted: its header decrypted tells
            let Some(hk) = keys.header_key else {
                return Err(NxError(format!(
                    "{path}: not an NSP or XCI (and no header key to try an NCA)"
                )));
            };
            let mut hdr = h;
            xts_decrypt(
                &Aes128Key::new(hk[..16].try_into().unwrap()),
                &Aes128Key::new(hk[16..].try_into().unwrap()),
                0,
                0x200,
                &mut hdr,
            );
            if &hdr[0x200..0x204] != b"NCA3" && &hdr[0x200..0x204] != b"NCA2" {
                return Err(NxError(format!("{path}: not an NSP, XCI or NCA")));
            }
            (
                Kind::BareNca,
                vec![Entry {
                    name: "nca".into(),
                    off: 0,
                    size: file.len(),
                }],
            )
        };
        let (tickets, personal) = load_tickets(&*file, &entries);
        Ok(Self {
            path,
            file,
            kind,
            entries,
            tickets,
            personal,
        })
    }

    /// The entry of that name, letter case aside
    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }

    pub fn leaf(&self) -> &str {
        leaf(&self.path)
    }
}

/// Test dumps: a PFS0 of named files (with its string table padded as consoles pad it is not needed: offsets are what is read)
#[cfg(test)]
pub(crate) fn pfs0(files: &[(&str, &[u8])], hfs: bool) -> Vec<u8> {
    let es = if hfs { 0x40 } else { 0x18 };
    let mut strings = Vec::new();
    let mut tab = Vec::new();
    let mut data = Vec::new();
    for (name, bytes) in files {
        let mut e = vec![0u8; es];
        e[0..8].copy_from_slice(&(data.len() as u64).to_le_bytes());
        e[8..16].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        e[16..20].copy_from_slice(&(strings.len() as u32).to_le_bytes());
        tab.extend(e);
        strings.extend(name.as_bytes());
        strings.push(0);
        data.extend_from_slice(bytes);
    }
    let mut out = Vec::new();
    out.extend(if hfs { b"HFS0" } else { b"PFS0" });
    out.extend((files.len() as u32).to_le_bytes());
    out.extend((strings.len() as u32).to_le_bytes());
    out.extend([0u8; 4]);
    out.extend(tab);
    out.extend(strings);
    out.extend(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(rights: [u8; 16], key: [u8; 16], personal: bool) -> Vec<u8> {
        let mut t = vec![0u8; 0x2C0];
        t[0..4].copy_from_slice(&0x10004u32.to_le_bytes()); // RSA-2048 SHA-256: body at 0x140
        t[0x140 + 0x40..0x140 + 0x50].copy_from_slice(&key);
        t[0x140 + 0x141] = personal as u8;
        t[0x140 + 0x160..0x140 + 0x170].copy_from_slice(&rights);
        t
    }

    #[test]
    fn nsp_entries_and_common_tickets() {
        let (a, b) = (
            ticket([1; 16], [2; 16], false),
            ticket([3; 16], [4; 16], true),
        );
        let mut nsp = pfs0(&[("x.nca", b"hello"), ("a.tik", &a), ("b.tik", &b)], false);
        nsp.resize(0x400.max(nsp.len()), 0);
        let c = Container::from_reader("game.nsp".into(), Arc::new(nsp.clone()), &Keys::default())
            .unwrap();
        assert_eq!(c.kind, Kind::Nsp);
        let e = c.find("X.NCA").unwrap();
        let mut buf = [0u8; 5];
        c.file.read_at(e.off, &mut buf).unwrap();
        assert_eq!(&buf, b"hello");
        assert!(
            c.tickets
                == vec![TitleKey {
                    rights: [1; 16],
                    key: [2; 16]
                }],
            "the common ticket only (no Debug: title keys never reach a log)"
        );
        assert_eq!(c.personal, 1);
        assert_eq!(c.leaf(), "game.nsp");
    }

    #[test]
    fn xci_reads_the_secure_partition_only() {
        let secure = pfs0(&[("g.nca", b"game")], true);
        let normal = pfs0(&[("m.cnmt.nca", b"other")], true);
        let root_at = 0x200u64;
        let root = pfs0(&[("normal", &normal), ("secure", &secure)], true);
        let mut xci = vec![0u8; root_at as usize];
        xci[0x100..0x104].copy_from_slice(b"HEAD");
        xci[0x130..0x138].copy_from_slice(&root_at.to_le_bytes());
        xci.extend(root);
        xci.resize(0x400.max(xci.len()), 0);
        let c = Container::from_reader("g.xci".into(), Arc::new(xci), &Keys::default()).unwrap();
        assert_eq!(c.kind, Kind::Xci);
        assert_eq!(
            c.entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["g.nca"]
        );
        let mut buf = [0u8; 4];
        c.file.read_at(c.entries[0].off, &mut buf).unwrap();
        assert_eq!(&buf, b"game");
    }

    #[test]
    fn not_a_dump() {
        let e =
            Container::from_reader("x.bin".into(), Arc::new(vec![0u8; 0x400]), &Keys::default())
                .err()
                .unwrap();
        assert_eq!(
            e.0,
            "x.bin: not an NSP or XCI (and no header key to try an NCA)"
        );
        let k = Keys {
            header_key: Some([0; 32]),
            ..Default::default()
        };
        assert_eq!(
            Container::from_reader("x.bin".into(), Arc::new(vec![0u8; 0x400]), &k)
                .err()
                .unwrap()
                .0,
            "x.bin: not an NSP, XCI or NCA"
        );
        assert_eq!(
            Container::from_reader("s.nsp".into(), Arc::new(vec![0u8; 0x10]), &k)
                .err()
                .unwrap()
                .0,
            "s.nsp: too small"
        );
    }
}
