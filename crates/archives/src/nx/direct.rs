// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// A game's RomFS read straight from its NSP or XCI files (nx_direct.c nximport_romfs_open and friends): the spec "nsp:<file>[|<file>...][|aoc/<n>]"
// names the dump's files; the base's or the newest update's program NCA (or add-on n's data NCA) gives the RomFS; its tables become one flat index
// (entry 0 the root; a directory's children follow one another in name order, so a path is found by binary search) and a file is read at any
// offset from its section, decrypted as it is read.

use super::container::Container;
use super::flat_raw;
pub use super::flat_raw::RomfsEnt;
use super::keys::Keys;
use super::nca::{CRYPT_BKTR, CRYPT_CTR, CRYPT_NONE, CRYPT_XTS, FS_ROMFS, Nca};
#[cfg(test)]
use super::read_at::u64le;
use super::table_raw::{self, Layout, Tables};
use super::titles::{Title, TitleKind, titles};
use super::{NxError, Result};
use std::path::Path;

/// The files a spec may name (nx_direct.c DIRECT_MAX_FILES)
const MAX_FILES: usize = 4;

pub struct DirectRomfs {
    pub nca: Nca,
    pub sec: usize,
    pub entries: Vec<RomfsEnt>,
    /// a file's offset in the section (0 for a directory)
    pub offs: Vec<u64>,
    pub names: Vec<u8>,
    _containers: Vec<Container>,
}

struct Index {
    entries: Vec<RomfsEnt>,
    offs: Vec<u64>,
    names: Vec<u8>,
}

fn index(n: &Nca, sec: usize) -> Result<Index> {
    let section = n
        .sections
        .get(sec)
        .and_then(Option::as_ref)
        .filter(|x| x.fs_type == FS_ROMFS)
        .ok_or_else(|| NxError(format!("{}: section {sec} is not a RomFS", n.id)))?;
    let mut header = [0; 80];
    n.read(sec, section.data_off, &mut header)?;
    let error = |e: &std::ffi::CStr| NxError(format!("{}: {}", n.id, e.to_string_lossy()));
    let layout = Layout::parse(&header, section.data_off, n.read_end(sec)?).map_err(error)?;
    let (mut dm, mut fm) = (vec![0; layout.dms as usize], vec![0; layout.fms as usize]);
    n.read(sec, layout.dm, &mut dm)?;
    n.read(sec, layout.fm, &mut fm)?;
    let tables = Tables {
        dm: &dm,
        fm: &fm,
        layout: &layout,
    };
    let plan = tables.plan().map_err(error)?;
    let mut entries = vec![RomfsEnt::default(); plan.entries];
    let mut offs = vec![0; plan.entries];
    let mut names = vec![0; plan.names];
    let mut scratch = vec![0; plan.entries + plan.width];
    tables
        .fill(&mut entries, &mut offs, &mut names, &mut scratch)
        .map_err(error)?;
    Ok(Index {
        entries,
        offs,
        names,
    })
}

/// Native NX exposes logical files from the same validated RomFS index as
/// direct loading. Each directory's children occupy a contiguous range.
pub fn romfs_files(n: &Nca, sec: usize) -> Result<Vec<(String, u64, u64)>> {
    let idx = index(n, sec)?;
    let mut files = Vec::new();
    let mut dirs = vec![(0, String::new())];
    while let Some((id, prefix)) = dirs.pop() {
        let dir: RomfsEnt = idx.entries[id];
        for i in dir.first as usize..(dir.first + dir.size) as usize {
            let ent = idx.entries[i];
            let at = ent.name_off as usize;
            let name = std::str::from_utf8(&idx.names[at..at + ent.name_len as usize])
                .map_err(|_| NxError("non-UTF8 RomFS path".into()))?;
            if name.contains(['\0', '\\']) {
                return Err(NxError("invalid RomFS component".into()));
            }
            let path = format!("{prefix}{name}");
            if ent.is_dir != 0 {
                dirs.push((i, format!("{path}/")));
            } else {
                files.push((path, idx.offs[i], ent.size));
            }
        }
    }
    Ok(files)
}

fn crypt_supported(n: &Nca, s: usize, patch_ok: bool, role: &str) -> Result<()> {
    match n.sections[s].as_ref().map_or(0, |x| x.crypt_type) {
        CRYPT_NONE | CRYPT_CTR => Ok(()),
        CRYPT_BKTR if patch_ok => Ok(()),
        t => Err(NxError(format!(
            "the {role}'s RomFS section uses encryption type {t} ({}), which cannot be read directly",
            match t {
                CRYPT_XTS => "AES-XTS",
                CRYPT_BKTR => "a patch of another title's RomFS",
                5 | 6 => "AES-CTR without layer hashes",
                _ => "unknown",
            }
        ))),
    }
}

/// The NCA `id` of title `t` in container `c`, with its key
fn open_nca(c: &Container, keys: &Keys, id: &str, role: &str) -> Result<Nca> {
    let nm = format!("{id}.nca");
    let e = if id.is_empty() { None } else { c.find(&nm) }.ok_or_else(|| {
        NxError(format!(
            "{}: the {role} NCA {} is not in the file",
            c.leaf(),
            if id.is_empty() { "(none in CNMT)" } else { &nm }
        ))
    })?;
    let n = Nca::open(c, e, keys)?;
    if !n.key_ok() {
        return Err(NxError(if n.has_rights && c.personal > 0 {
            format!(
                "{}: the {role} NCA's ticket is personalized (its title key is wrapped for one console), which cannot be read",
                c.leaf()
            )
        } else {
            format!(
                "{}: the {role} NCA cannot be decrypted: {}",
                c.leaf(),
                n.key_why
            )
        }));
    }
    Ok(n)
}

impl DirectRomfs {
    pub fn open(spec: &str, keys: &Keys) -> Result<Self> {
        use super::selection_raw::{self, Error as SelectionError, Kind as ContentKind, Record};
        let parts = spec
            .strip_prefix("nsp:")
            .filter(|p| p.len() < 2048)
            .ok_or_else(|| NxError("not a dump spec (expected nsp:<file>[|<file>...])".into()))?;
        let (parts, pick) = parts
            .split_once("|pick/")
            .map_or((parts, None), |(files, pick)| {
                (files, Some(pick.as_bytes()))
            });
        let mut aoc: Option<u32> = None;
        let mut cs: Vec<(Container, Vec<Title>)> = Vec::new();
        let list: Vec<&str> = parts.split('|').collect();
        for (i, p) in list.iter().enumerate() {
            if let Some(n) = p.strip_prefix("aoc/").filter(|n| {
                !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && i + 1 == list.len()
            }) {
                if n.len() > 4 {
                    return Err(NxError(format!("no add-on content {n} in the dump")));
                }
                aoc = Some(n.parse().unwrap());
                break;
            }
            if p.is_empty() {
                return Err(NxError("empty file path in dump spec".into()));
            }
            if cs.len() == MAX_FILES {
                return Err(NxError(format!("more than {MAX_FILES} files in dump spec")));
            }
            let c = Container::open(Path::new(p), keys)?;
            if let Some(e) = c.entries.iter().find(|e| {
                e.name.len() > 4
                    && e.name.as_bytes()[e.name.len() - 4..].eq_ignore_ascii_case(b".ncz")
            }) {
                return Err(NxError(format!(
                    "{} is a compressed dump (NSZ / XCZ: {}), which cannot be read directly",
                    c.leaf(),
                    e.name
                )));
            }
            let ts = titles(&c, keys)?;
            cs.push((c, ts));
        }
        if cs.is_empty() {
            return Err(NxError("no file in dump spec".into()));
        }
        let records = cs.iter().flat_map(|(c, ts)| {
            ts.iter().map(move |t| {
                let kind = match t.kind {
                    TitleKind::Base => ContentKind::Base,
                    TitleKind::Update => ContentKind::Update,
                    TitleKind::AddOn => ContentKind::Addon,
                };
                let id = if t.kind == TitleKind::AddOn {
                    &t.data
                } else {
                    &t.program
                };
                Record {
                    item: (c, t),
                    kind,
                    app: if t.kind == TitleKind::Base {
                        t.title_id
                    } else {
                        t.app_id
                    },
                    title: t.title_id,
                    version: t.version,
                    content: id.as_bytes(),
                }
            })
        });
        let choice = selection_raw::choose(records, 0, false, aoc, pick).map_err(|e| {
            NxError(match e {
                SelectionError::Invalid => "invalid direct selection".into(),
                SelectionError::WrongApp(_, app) => {
                    format!("ambiguous dump for {app:016X}, rebuild direct")
                }
                SelectionError::Ambiguous => "ambiguous dump, rebuild direct".into(),
                SelectionError::Missing => match aoc {
                    Some(a) => format!("no add-on content {a} in the dump"),
                    None => "no base or update of a game in the dump".into(),
                },
                SelectionError::Changed => "direct game content changed, rebuild the game".into(),
            })
        })?;
        let (nca, sec) = if let Some((c, t)) = choice.addon {
            let n = open_nca(c, keys, &t.data, "add-on data")?;
            let s = n
                .find_section(FS_ROMFS)
                .ok_or_else(|| NxError(format!("add-on {:016x} has no RomFS", t.title_id)))?;
            crypt_supported(&n, s, false, "add-on")?;
            let mut n = n;
            n.prepare(s)?;
            (n, s)
        } else {
            let (base, upd) = (choice.base, choice.update);
            let b = base
                .map(|(c, t)| open_nca(c, keys, &t.program, "base program"))
                .transpose()?;
            let u = upd
                .map(|(c, t)| open_nca(c, keys, &t.program, "update program"))
                .transpose()?;
            let brom = b.as_ref().and_then(|b| b.find_section(FS_ROMFS));
            let urom = u.as_ref().and_then(|u| u.find_section(FS_ROMFS));
            let (mut top, sec, role) = match (b, u, urom) {
                (b, Some(mut u), Some(us)) => {
                    if u.sections[us].as_ref().unwrap().crypt_type == CRYPT_BKTR {
                        let version = upd.unwrap().1.version;
                        let Some(b) = b else {
                            return Err(NxError(format!(
                                "the update v{version} patches the base game's RomFS: the base dump must be among the files"
                            )));
                        };
                        if let Some(bs) = brom {
                            crypt_supported(&b, bs, false, "base")?;
                        }
                        u.set_base(us, brom.map(|bs| (b, bs)))?;
                    }
                    (u, us, "update")
                }
                (Some(b), _, _) if brom.is_some() => {
                    let bs = brom.unwrap();
                    if b.sections[bs].as_ref().unwrap().sparse.is_some() {
                        return Err(NxError("the base dump's RomFS is sparse: the update dump must be among the files".into()));
                    }
                    (b, bs, "base")
                }
                _ => return Err(NxError("the game has no RomFS".into())),
            };
            crypt_supported(&top, sec, true, role)?;
            top.prepare(sec)?;
            (top, sec)
        };
        let Index {
            entries,
            offs,
            names,
        } = index(&nca, sec)?;
        Ok(Self {
            nca,
            sec,
            entries,
            offs,
            names,
            _containers: cs.into_iter().map(|(c, _)| c).collect(),
        })
    }

    /// The entry of a path relative to the RomFS root ('/' or '\\' between names; "." passed over), 0 the root; None when there is none
    pub fn find(&self, rel: &[u8]) -> Option<usize> {
        flat_raw::find(&self.entries, &self.names, rel)
    }

    /// Up to buf.len() bytes of file entry `idx` from `off`: how many were read (0 at or past the end)
    pub fn read(&self, idx: usize, off: u64, buf: &mut [u8]) -> Result<usize> {
        let e = self
            .entries
            .get(idx)
            .filter(|e| e.is_dir == 0)
            .ok_or_else(|| NxError("invalid RomFS file entry".into()))?;
        let (at, n) = table_raw::range(self.offs[idx], e.size, off, buf.len())
            .ok_or_else(|| NxError("invalid RomFS file entry".into()))?;
        if n != 0 {
            self.nca.read(self.sec, at, &mut buf[..n])?;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::super::container::pfs0;
    use super::super::crypto::{Aes128Key, xts_decrypt, xts_encrypt};
    use super::super::nca::FS_PFS0;
    use super::super::testdump::{self, Sec};
    use super::super::titles::cnmt;
    use super::*;

    #[test]
    fn directory_index_orders_bytes_and_rejects_file_directory_collisions() {
        let mut dm = [0; 52];
        dm[8] = 24;
        dm[28..40].fill(255);
        dm[44] = 1;
        dm[48] = b'd';
        let mut fm = [0; 108];
        for (i, name) in [b"\xff".as_slice(), b"ab", b"a"].iter().enumerate() {
            let k = i * 36;
            let next = if i == 2 { u32::MAX } else { (k + 36) as u32 };
            fm[k + 4..k + 8].copy_from_slice(&next.to_le_bytes());
            fm[k + 28] = name.len() as u8;
            fm[k + 32..k + 32 + name.len()].copy_from_slice(name);
        }
        let layout = Layout {
            dm: 0,
            dms: 52,
            fm: 0,
            fms: 108,
            data: 0,
            end: 256,
        };
        let mut entries = [RomfsEnt::default(); 5];
        let mut names = [0; 5];
        for &name in b"da" {
            dm[48] = name;
            let t = Tables {
                dm: &dm,
                fm: &fm,
                layout: &layout,
            };
            let result = t.fill(&mut entries, &mut [0; 5], &mut names, &mut [0; 9]);
            if name == b'a' {
                assert_eq!(result, Err(c"repeated name in RomFS"));
            } else {
                result.unwrap();
                assert_eq!(&names, b"aabd\xff");
                assert_eq!(flat_raw::find(&entries, &names, b"\xff"), Some(4));
            }
        }
    }

    /// A base game's NSP with these RomFS files, written to a temporary file
    fn game(dir: &Path, files: &[(&str, &[u8])], crypt: u8) -> String {
        let prog_id = [0xAB; 16];
        let romfs = crate::romfs::build_romfs(files);
        let prog = testdump::nca(
            0,
            0x0100_AAAA_0000_B000,
            [0; 16],
            &[Sec {
                fs_type: FS_ROMFS,
                crypt_type: crypt,
                data_off: 0,
                bytes: romfs,
            }],
        );
        let meta = pfs0(
            &[(
                "Application.cnmt",
                &cnmt(0x80, 0x0100_AAAA_0000_B000, 0, 0, &[(1, 0, prog_id)]),
            )],
            false,
        );
        let m = testdump::nca(
            1,
            0x0100_AAAA_0000_B000,
            [0; 16],
            &[Sec {
                fs_type: FS_PFS0,
                crypt_type: CRYPT_CTR,
                data_off: 0,
                bytes: meta,
            }],
        );
        let nsp = testdump::nsp(&[
            ("ffffffffffffffffffffffffffffffff.cnmt.nca", &m),
            (&format!("{}.nca", "ab".repeat(16)), &prog),
        ]);
        let p = dir.join("game.nsp");
        std::fs::write(&p, nsp).unwrap();
        format!("nsp:{}", p.display())
    }

    #[test]
    fn a_base_games_romfs() {
        let dir = std::env::temp_dir().join(format!("nx_direct_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
        let files: Vec<(&str, &[u8])> = vec![
            ("b.txt", b"bee"),
            ("a/x.bin", &big),
            ("a/b/c.dat", b"deep"),
            ("a/aa", b""),
        ];
        for crypt in [CRYPT_CTR, CRYPT_NONE] {
            let r = DirectRomfs::open(&game(&dir, &files, crypt), &testdump::keys()).unwrap();
            assert_eq!(
                r.entries.len(),
                1 + 6,
                "root, a, b.txt, a/aa, a/b, a/x.bin, a/b/c.dat"
            );
            let root = r.entries[0];
            assert_eq!((root.is_dir, root.first, root.size), (1, 1, 2));
            let name = |i: usize| {
                std::str::from_utf8(
                    &r.names[r.entries[i].name_off as usize..][..r.entries[i].name_len as usize],
                )
                .unwrap()
                .to_string()
            };
            assert_eq!(
                (name(1), name(2)),
                ("a".into(), "b.txt".into()),
                "a directory's children in name order"
            );
            for (path, want) in &files {
                let i = r.find(path.as_bytes()).unwrap_or_else(|| panic!("{path}"));
                assert_eq!(r.entries[i].size, want.len() as u64);
                let mut got = vec![0u8; want.len() + 10];
                let n = r.read(i, 0, &mut got).unwrap();
                assert_eq!(&got[..n], *want, "{path}");
            }
            let i = r.find(b"\\a/./x.bin").unwrap();
            let mut part = [0u8; 100];
            assert_eq!(
                r.read(i, 69_950, &mut part).unwrap(),
                50,
                "a read at the end is short"
            );
            assert_eq!(&part[..50], &big[69_950..]);
            assert_eq!(r.read(i, 70_000, &mut part).unwrap(), 0);
            assert_eq!(r.find(b""), Some(0));
            assert!(r.find(b"a/nope").is_none() && r.find(b"b.txt/x").is_none());
            assert!(
                r.read(r.find(b"a").unwrap(), 0, &mut part).is_err(),
                "a directory is no file"
            );
        }
        assert_eq!(
            DirectRomfs::open("x", &testdump::keys()).err().unwrap().0,
            "not a dump spec (expected nsp:<file>[|<file>...])"
        );
        assert_eq!(
            DirectRomfs::open(
                &format!("{}|aoc/3", game(&dir, &files, CRYPT_CTR)),
                &testdump::keys()
            )
            .err()
            .unwrap()
            .0,
            "no add-on content 3 in the dump"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `nca` with its header changed
    fn with_header(mut nca: Vec<u8>, f: impl Fn(&mut [u8])) -> Vec<u8> {
        let k = testdump::HEADER_KEY;
        let k = [&k[..16], &k[16..]].map(|k| Aes128Key::new(k.try_into().unwrap()));
        xts_decrypt(&k[0], &k[1], 0, 0x200, &mut nca[..0xC00]);
        f(&mut nca[..0xC00]);
        xts_encrypt(&k[0], &k[1], 0, 0x200, &mut nca[..0xC00]);
        nca
    }

    fn romfs_nca(bytes: Vec<u8>) -> Vec<u8> {
        let sec = Sec {
            fs_type: FS_ROMFS,
            crypt_type: CRYPT_CTR,
            data_off: 0,
            bytes,
        };
        testdump::nca(0, APP, [0; 16], &[sec])
    }

    const APP: u64 = 0x0100_AAAA_0000_B000;

    /// A base's (version 0) or an update's NSP around its program NCA
    fn title(dir: &Path, version: u32, prog: &[u8]) -> String {
        let (kind, id) = if version == 0 {
            (0x80, APP)
        } else {
            (0x81, APP + 0x800)
        };
        let records = [(1, 0, [0xAB; 16])];
        let bytes = pfs0(
            &[("t.cnmt", &cnmt(kind, id, version, APP, &records))],
            false,
        );
        let sec = Sec {
            fs_type: FS_PFS0,
            crypt_type: CRYPT_CTR,
            data_off: 0,
            bytes,
        };
        let m = testdump::nca(1, id, [0; 16], &[sec]);
        let nsp = testdump::nsp(&[
            ("ffffffffffffffffffffffffffffffff.cnmt.nca", &m),
            (&format!("{}.nca", "ab".repeat(16)), prog),
        ]);
        let p = dir.join(format!("v{version}.nsp"));
        std::fs::write(&p, nsp).unwrap();
        p.display().to_string()
    }

    /// A table of an NCA of one set: entries of `size` bytes, each its numbers as (offset, value, bytes)
    fn table(size: usize, end: u64, entries: &[&[(usize, u64, usize)]]) -> Vec<u8> {
        let mut t = vec![0u8; 0x8000];
        t[4] = 1;
        t[8..16].copy_from_slice(&end.to_le_bytes());
        t[0x4004] = entries.len() as u8;
        t[0x4008..0x4010].copy_from_slice(&end.to_le_bytes());
        for (i, e) in entries.iter().enumerate() {
            for &(at, v, n) in *e {
                let at = 0x4010 + size * i + at;
                t[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
            }
        }
        t
    }

    fn put(h: &mut [u8], at: usize, v: u64) {
        h[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// An update's program NCA: patch data of `data` bytes, a relocation table of 0x8000 and a subsection table of `subs`
    fn patched(bytes: Vec<u8>, data: u64, subs: u64) -> Vec<u8> {
        with_header(romfs_nca(bytes), |h| {
            h[0x404] = CRYPT_BKTR;
            for (at, v, n) in [(0x100, data, 0x8000), (0x120, data + 0x8000, subs)] {
                put(h, 0x400 + at, v);
                put(h, 0x408 + at, n);
                h[0x410 + at..0x414 + at].copy_from_slice(b"BKTR");
            }
        })
    }

    #[test]
    fn an_update_that_maps_everything_to_the_base_or_nothing() {
        let dir = std::env::temp_dir().join(format!("nx_all_or_none_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut image = crate::romfs::build_romfs(&[("a", b"one"), ("b", b"two")]);
        image.resize(image.len().next_multiple_of(0x200), 0);
        let end = image.len() as u64;
        let base = title(&dir, 0, &romfs_nca(image.clone()));
        let open = |update: &str| {
            DirectRomfs::open(&format!("nsp:{base}|{update}"), &testdump::keys()).map(|r| {
                let mut got = [0u8; 3];
                r.read(r.find(b"b").unwrap(), 0, &mut got).unwrap();
                got
            })
        };
        // a code-only update: one relocation, no patch data and no subsection table
        let code_only = |patch| patched(table(0x14, end, &[&[(16, patch, 4)]]), 0, 0);
        assert_eq!(&open(&title(&dir, 1, &code_only(0))).unwrap(), b"two");
        let e = open(&title(&dir, 1, &code_only(1))).unwrap_err().0;
        assert!(e.ends_with("patch data without a subsection table"), "{e}");
        let none = patched(table(0x14, end, &[]), 0, 0);
        let e = open(&title(&dir, 1, &none)).unwrap_err().0;
        assert!(e.ends_with("empty relocation block"), "{e}");

        // a base whose program has no RomFS: an update that carries it all, and one that does not
        let exefs = Sec {
            fs_type: FS_PFS0,
            crypt_type: CRYPT_CTR,
            data_off: 0,
            bytes: pfs0(&[("main", b"code")], false),
        };
        title(&dir, 0, &testdump::nca(0, APP, [0; 16], &[exefs]));
        let mut all = image;
        all.extend(table(0x14, end, &[&[(16, 1, 4)]]));
        all.extend(table(0x10, end, &[&[(0xC, 0x0506_0700, 4)]]));
        let all = patched(all, end, 0x8000);
        assert_eq!(&open(&title(&dir, 1, &all)).unwrap(), b"two");
        let e = open(&title(&dir, 1, &code_only(0))).unwrap_err().0;
        assert!(e.contains("reads parts of the base game's RomFS"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_small_update_of_a_large_romfs() {
        let dir = std::env::temp_dir().join(format!("nx_patch_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let names: Vec<String> = (0..2000).map(|i| format!("d/file_{i:05}.bin")).collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (&n[..], &[7u8; 16][..])).collect();
        let mut image = crate::romfs::build_romfs(&files);
        image.resize(image.len().next_multiple_of(0x200), 0);
        let base = title(&dir, 0, &romfs_nca(image.clone()));

        // the update: 16 bytes of its own, the first file's, the rest is the base's
        let (end, x) = (image.len() as u64, u64le(&image, 0x48));
        let mut patch = vec![9u8; 0x200];
        patch.extend(table(
            0x14,
            end,
            &[
                &[],
                &[(0, x, 8), (16, 1, 4)],
                &[(0, x + 16, 8), (8, x + 16, 8)],
            ],
        ));
        patch.extend(table(0x10, 0x200, &[&[(0xC, 0x0506_0700, 4)]])); // the counter testdump::nca gives section 0
        assert!((patch.len() as u64) < u64le(&image, 0x40), "the file table");
        let update = title(&dir, 1, &patched(patch, 0x200, 0x8000));

        let r = DirectRomfs::open(&format!("nsp:{base}|{update}"), &testdump::keys()).unwrap();
        assert_eq!(r.entries.len(), 2002);
        for (name, want) in [(&names[0], [9u8; 16]), (&names[1999], [7; 16])] {
            let mut got = [0u8; 16];
            let i = r.find(name.as_bytes()).unwrap();
            assert_eq!(r.read(i, 0, &mut got).unwrap(), 16);
            assert_eq!(got, want, "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_compressed_romfs_with_tables_larger_than_its_section() {
        let dir = std::env::temp_dir().join(format!("nx_packed_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        const ZEROS: u64 = 1 << 20;
        for past in [0, 1 << 20] {
            // the file table once more at the end, with zeros after it that the section does not store
            let mut image = crate::romfs::build_romfs(&[("a", b"one"), ("b", b"two")]);
            let (at, n) = (u64le(&image, 0x38) as usize, u64le(&image, 0x40));
            let stored = image.len().next_multiple_of(16) as u64;
            let fm = image[at..at + n as usize].to_vec();
            image.resize(stored as usize, 0);
            image.extend(fm);
            put(&mut image, 0x38, stored);
            put(&mut image, 0x40, n + ZEROS + past);
            let data = image.len() as u64;
            let toff = data.next_multiple_of(16);
            image.resize(toff as usize, 0);
            image.extend(table(
                0x18,
                data + ZEROS,
                &[&[(0x14, data, 4)], &[(0, data, 8), (0x10, 1, 1)]],
            ));
            let nca = with_header(romfs_nca(image), |h| {
                put(h, 0x578, toff);
                put(h, 0x580, 0x8000);
                h[0x588..0x58C].copy_from_slice(b"BKTR");
                h[0x58C] = 1;
                h[0x590] = 2;
            });
            let r = DirectRomfs::open(&format!("nsp:{}", title(&dir, 0, &nca)), &testdump::keys());
            if past != 0 {
                let e = r.err().unwrap().0;
                assert!(e.ends_with("RomFS tables too large"), "{e}");
                continue;
            }
            let r = r.unwrap();
            let mut got = [0u8; 3];
            r.read(r.find(b"b").unwrap(), 0, &mut got).unwrap();
            assert_eq!(&got, b"two");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Times on this machine, not a check: cargo test --release -p archives bench_direct -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_direct() {
        use std::time::Instant;
        // NX_BENCH_KEEP=<dir>: the one-file dump stays there as game.nsp, to time the packer's reads of it
        let keep = std::env::var_os("NX_BENCH_KEEP");
        let dir = keep
            .clone()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("nx_bench_{}", std::process::id()))
            });
        std::fs::create_dir_all(&dir).unwrap();
        let tiny = [7u8; 16];
        let names: Vec<String> = (0..60_000)
            .map(|i| format!("one/f{i:06}"))
            .chain((0..40_000).map(|i| format!("d{:03}/f{i:06}", i % 400)))
            .collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &tiny[..])).collect();
        let spec = game(&dir, &files, CRYPT_CTR);
        let t = Instant::now();
        let r = DirectRomfs::open(&spec, &testdump::keys()).unwrap();
        println!(
            "open, 100000 files (60000 in one directory): {:?}",
            t.elapsed()
        );
        drop(r);
        let big: Vec<u8> = (0..256u32 << 20).map(|i| (i % 251) as u8).collect();
        let spec = game(&dir, &[("big.bin", &big)], CRYPT_CTR);
        drop(big);
        let t = Instant::now();
        let r = DirectRomfs::open(&spec, &testdump::keys()).unwrap();
        println!("open, one file: {:?}", t.elapsed());
        let i = r.find(b"big.bin").unwrap();
        let mut buf = vec![0u8; 1 << 20];
        let t = Instant::now();
        for k in 0..256u64 {
            r.read(i, k << 20, &mut buf).unwrap();
        }
        let s = t.elapsed().as_secs_f64();
        println!("sequential 1 MiB reads: {:.0} MiB/s", 256.0 / s);
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let t = Instant::now();
        for _ in 0..32_768 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            r.read(i, x % ((256 << 20) - 8192), &mut buf[..8192])
                .unwrap();
        }
        let s = t.elapsed().as_secs_f64();
        println!(
            "random 8 KiB reads: {:.0} reads/s, {:.0} MiB/s",
            32_768.0 / s,
            256.0 / s
        );
        drop(r);
        if keep.is_none() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
