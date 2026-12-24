// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// A game's RomFS read straight from its NSP or XCI files (nx_direct.c nximport_romfs_open and friends): the spec "nsp:<file>[|<file>...][|aoc/<n>]"
// names the dump's files; the base's or the newest update's program NCA (or add-on n's data NCA) gives the RomFS; its tables become one flat index
// (entry 0 the root; a directory's children follow one another in name order, so a path is found by binary search) and a file is read at any
// offset from its section, decrypted as it is read.

use super::container::Container;
pub use super::flat_raw::RomfsEnt;
use super::flat_raw::{self, Bad, Kid};
use super::keys::Keys;
use super::nca::{CRYPT_BKTR, CRYPT_CTR, CRYPT_NONE, CRYPT_XTS, FS_ROMFS, Nca};
use super::read_at::{u32le, u64le};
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

struct Node {
    name: Vec<u8>,
    dir: bool,
    off: u64,
    size: u64,
    kids: Vec<Node>,
}

impl Node {
    /// A child in name order (bytes compared, a shorter prefix first); a repeated name is an error
    fn add(&mut self, k: Node) -> Result<&mut Node> {
        match self.kids.binary_search_by(|x| x.name.cmp(&k.name)) {
            Ok(_) => Err(NxError(format!(
                "repeated name {}",
                String::from_utf8_lossy(&k.name)
            ))),
            Err(i) => {
                self.kids.insert(i, k);
                Ok(&mut self.kids[i])
            }
        }
    }
}

/// A name as the C reader keeps it: up to its first NUL
fn cstr(b: &[u8]) -> Vec<u8> {
    b[..b.iter().position(|&x| x == 0).unwrap_or(b.len())].to_vec()
}

struct Walk<'a> {
    dm: &'a [u8],
    fm: &'a [u8],
    data: u64,
    dirs_left: u64,
    files_left: u64,
}

fn walk(c: &mut Walk, dir: &mut Node, d: u32, depth: u32) -> Result<()> {
    let err = |m: &str| NxError(m.to_string());
    if depth > 64 {
        return Err(err("RomFS too deep"));
    }
    if d as u64 + 0x18 > c.dm.len() as u64 {
        return Err(err("RomFS directory entry out of range"));
    }
    let (mut child, mut file) = (u32le(c.dm, d as usize + 8), u32le(c.dm, d as usize + 12));
    while file != u32::MAX {
        let f = file as usize;
        if f as u64 + 0x20 > c.fm.len() as u64 {
            return Err(err("RomFS file entry out of range"));
        }
        if c.files_left == 0 {
            return Err(err("RomFS has more files than its table holds"));
        }
        c.files_left -= 1;
        let nl = u32le(c.fm, f + 0x1C) as usize;
        if f + 0x20 + nl > c.fm.len() {
            return Err(err("RomFS file name out of range"));
        }
        dir.add(Node {
            name: cstr(&c.fm[f + 0x20..f + 0x20 + nl]),
            dir: false,
            off: c
                .data
                .checked_add(u64le(c.fm, f + 8))
                .ok_or_else(|| err("RomFS file entry out of range"))?,
            size: u64le(c.fm, f + 16),
            kids: vec![],
        })?;
        file = u32le(c.fm, f + 4);
    }
    while child != u32::MAX {
        let s = child as usize;
        if s as u64 + 0x18 > c.dm.len() as u64 {
            return Err(err("RomFS directory entry out of range"));
        }
        if c.dirs_left == 0 {
            return Err(err("RomFS has more directories than its table holds"));
        }
        c.dirs_left -= 1;
        let nl = u32le(c.dm, s + 0x14) as usize;
        if s + 0x18 + nl > c.dm.len() {
            return Err(err("RomFS directory name out of range"));
        }
        let k = dir.add(Node {
            name: cstr(&c.dm[s + 0x18..s + 0x18 + nl]),
            dir: true,
            off: 0,
            size: 0,
            kids: vec![],
        })?;
        walk(c, k, child, depth + 1)?;
        child = u32le(c.dm, s + 4);
    }
    Ok(())
}

/// The RomFS section's tree (nx_romfs_tree)
fn romfs_tree(n: &Nca, s: usize) -> Result<Node> {
    let sec = n.sections[s]
        .as_ref()
        .filter(|x| x.fs_type == FS_ROMFS)
        .ok_or_else(|| NxError(format!("{}: section {s} is not a RomFS", n.id)))?;
    let mut h = [0u8; 0x50];
    n.read(s, sec.data_off, &mut h)?;
    if u64le(&h, 0) != 0x50 {
        return Err(NxError(format!(
            "{}: section {s} has no RomFS header (wrong key or base?)",
            n.id
        )));
    }
    let (dmo, dms, fmo, fms) = (
        u64le(&h, 0x18),
        u64le(&h, 0x20),
        u64le(&h, 0x38),
        u64le(&h, 0x40),
    );
    // tables no larger than the section that holds them, checked before they are allocated
    if dms > 512 << 20 || fms > 512 << 20 || dms > sec.size || fms > sec.size {
        return Err(NxError(format!("{}: RomFS tables too large", n.id)));
    }
    let at = |o: u64| {
        sec.data_off
            .checked_add(o)
            .ok_or_else(|| NxError(format!("{}: RomFS table out of range", n.id)))
    };
    let (mut dm, mut fm) = (vec![0u8; dms as usize], vec![0u8; fms as usize]);
    n.read(s, at(dmo)?, &mut dm)?;
    n.read(s, at(fmo)?, &mut fm)?;
    let mut root = Node {
        name: vec![],
        dir: true,
        off: 0,
        size: 0,
        kids: vec![],
    };
    let mut c = Walk {
        dm: &dm,
        fm: &fm,
        data: at(u64le(&h, 0x48))?,
        dirs_left: dms / 0x18,
        files_left: fms / 0x20,
    };
    walk(&mut c, &mut root, 0, 0)?;
    Ok(root)
}

fn kids(d: &Node) -> impl Iterator<Item = Kid<'_, &Node>> {
    d.kids.iter().map(|k| Kid {
        node: k,
        name: &k.name,
        dir: k.dir,
        size: k.size,
        off: k.off,
    })
}

/// The tree as one flat index (build_flat_index)
fn flatten(root: &Node) -> Result<(Vec<RomfsEnt>, Vec<u64>, Vec<u8>)> {
    let c = flat_raw::count(root, kids).map_err(|b| {
        NxError(match b {
            Bad::Name => "RomFS contains an invalid entry name".into(),
            Bad::TooMany => "RomFS has too many entries".into(),
        })
    })?;
    let mut e = vec![RomfsEnt::default(); c.entries as usize];
    let mut offs = vec![0u64; c.entries as usize];
    let mut names = vec![0u8; c.names as usize];
    let mut queue = vec![root; c.dirs as usize];
    flat_raw::fill(root, kids, &mut queue, &mut e, &mut offs, &mut names)
        .ok_or_else(|| NxError("RomFS has too many entries".into()))?;
    Ok((e, offs, names))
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
        let parts = spec
            .strip_prefix("nsp:")
            .filter(|p| p.len() < 2048)
            .ok_or_else(|| NxError("not a dump spec (expected nsp:<file>[|<file>...])".into()))?;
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
        let (nca, sec) = if let Some(a) = aoc {
            let (c, t) = cs
                .iter()
                .flat_map(|(c, ts)| ts.iter().map(move |t| (c, t)))
                .find(|(_, t)| t.kind == TitleKind::AddOn && (t.title_id & 0xfff) as u32 == a)
                .ok_or_else(|| NxError(format!("no add-on content {a} in the dump")))?;
            let n = open_nca(c, keys, &t.data, "add-on data")?;
            let s = n
                .find_section(FS_ROMFS)
                .ok_or_else(|| NxError(format!("add-on {:016x} has no RomFS", t.title_id)))?;
            crypt_supported(&n, s, false, "add-on")?;
            let mut n = n;
            n.prepare(s)?;
            (n, s)
        } else {
            let all = || cs.iter().flat_map(|(c, ts)| ts.iter().map(move |t| (c, t)));
            let base = all().find(|(_, t)| t.kind == TitleKind::Base);
            let app = base.map_or(0, |(_, t)| t.title_id);
            let upd = all()
                .filter(|(_, t)| t.kind == TitleKind::Update && (app == 0 || t.app_id == app))
                .fold(None, |best: Option<(&Container, &Title)>, x| match best {
                    Some(b) if b.1.version >= x.1.version => Some(b),
                    _ => Some(x),
                });
            if base.is_none() && upd.is_none() {
                return Err(NxError("no base or update of a game in the dump".into()));
            }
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
                        let Some(bs) = brom else {
                            return Err(NxError(format!(
                                "the update v{version} patches the base game's RomFS, which the base dump lacks"
                            )));
                        };
                        crypt_supported(&b, bs, false, "base")?;
                        u.set_base(us, b, bs)?;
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
        let tree = romfs_tree(&nca, sec)?;
        let (entries, offs, names) = flatten(&tree)?;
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
        if off >= e.size || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min((e.size - off) as usize);
        self.nca.read(
            self.sec,
            self.offs[idx]
                .checked_add(off)
                .ok_or_else(|| NxError("invalid RomFS file entry".into()))?,
            &mut buf[..n],
        )?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::super::container::pfs0;
    use super::super::nca::FS_PFS0;
    use super::super::testdump::{self, Sec};
    use super::super::titles::cnmt;
    use super::*;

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
