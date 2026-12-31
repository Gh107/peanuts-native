// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// The shader split of a direct NSP/XCI dump folder (`nsp-direct.tsv`, written by the importer's
// `extract_exefs`): the ExeFS lies extracted beside the manifest, the RomFS and the add-ons
// stay in the encrypted NSP/XCI files and are read where they are (`archives::nx::direct`, the reader
// `engine/peanuts/nsp_romfs.py` uses too). The sources are named as a
// `.nup` of the same game names them: `main`, `main/<file>`, `/<RomFS path>`, `/aoc/<index>/<path>`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use archives::nx::direct::DirectRomfs;
use archives::nx::keys::Keys;
use archives::scanner::read_bounded_vec;
use pnk_format::PnkError;
use shader_split::extract::phyre::{KitArchives, KitScan};
use shader_split::{
    DEFAULT_MAX_BLOB_BYTES, ShaderCollector, SplitError, scan_file_path_with_label, scan_reader,
};

pub const MANIFEST: &str = "nsp-direct.tsv";

/// The manifest of a direct dump folder (`NspDirect.java`, `nsp_romfs.py parse_manifest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub dir: PathBuf,
    pub version: u32,
    pub base: PathBuf,
    pub update: Option<PathBuf>,
    pub pick: String,
    /// (index, file, selection), by index
    pub aoc: Vec<(u32, PathBuf, String)>,
}

pub fn is_direct(dir: &Path) -> bool {
    dir.join(MANIFEST).is_file()
}

pub fn parse_manifest(dir: &Path) -> Result<Manifest, PnkError> {
    let path = dir.join(MANIFEST);
    let text = fs::read_to_string(&path)
        .map_err(|e| PnkError::new("io", format!("read {}: {e}", path.display())))?;
    let bad = |what: &str| PnkError::new("nsp_direct", format!("{}: {what}", path.display()));
    let (mut fmt, mut version, mut base, mut update) = (None, 0u32, None, None);
    let (mut app, mut pick) = (String::new(), String::new());
    let mut aoc = std::collections::BTreeMap::new(); // by index; a later row of an index replaces an earlier one, as in NspDirect.read
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        match (c[0], c.len()) {
            ("format", n) if n >= 2 => fmt = Some(c[1].trim().to_string()),
            ("title_id", n) if n >= 2 => app = c[1].trim().to_ascii_uppercase(),
            ("pick", n) if n >= 2 => pick = c[1].to_owned(),
            ("version", n) if n >= 2 => {
                version = c[1].trim().parse().map_err(|_| bad("bad version"))?
            }
            ("base", n) if n >= 2 => base = Some(PathBuf::from(c[1])),
            ("update", n) if n >= 2 => update = Some(PathBuf::from(c[1])),
            ("aoc", n) if n >= 4 => {
                aoc.insert(
                    c[1].trim()
                        .parse::<u32>()
                        .map_err(|_| bad("bad aoc index"))?,
                    (
                        PathBuf::from(c[3]),
                        c[2].to_ascii_uppercase(),
                        c.get(4).unwrap_or(&"").to_string(),
                    ),
                );
            }
            _ => {}
        }
    }
    if fmt.as_deref() == Some("2") {
        let hex = |s: &str, width| s.len() == width && s.bytes().all(|c| c.is_ascii_hexdigit());
        let fields: Vec<_> = pick.split('/').collect();
        if !hex(&app, 16)
            || fields.len() != 4
            || fields[0] != app
            || fields[1] != version.to_string()
            || !hex(fields[2], 32)
            || (if update.is_some() {
                !hex(fields[3], 32)
            } else {
                fields[3] != "-"
            })
        {
            return Err(bad("invalid program selection"));
        }
        for (_, id, token) in aoc.values() {
            let fields: Vec<_> = token.split('/').collect();
            if fields.len() != 4
                || fields[0] != app
                || fields[1].parse::<u32>().is_err()
                || !hex(id, 16)
                || fields[2] != id
                || !hex(fields[3], 32)
            {
                return Err(bad("invalid add-on selection"));
            }
        }
    } else if fmt.as_deref() != Some("1") {
        return Err(bad("unsupported format"));
    }
    let aoc = aoc
        .into_iter()
        .map(|(idx, (file, _, token))| (idx, file, token))
        .collect();
    Ok(Manifest {
        dir: dir.to_path_buf(),
        version,
        pick,
        base: base.ok_or_else(|| bad("missing base row"))?,
        update,
        aoc,
    })
}

fn with_pick(spec: String, pick: &str) -> String {
    if pick.is_empty() {
        spec
    } else {
        format!("{spec}|pick/{pick}")
    }
}

impl Manifest {
    /// `nsp:<base>[|<update>]`, as `NspDirect.Manifest.romfsSpec`
    pub fn romfs_spec(&self) -> String {
        let b = self.base.to_string_lossy();
        let paths = match &self.update {
            Some(u) if *u != self.base => format!("nsp:{b}|{}", u.to_string_lossy()),
            _ => format!("nsp:{b}"),
        };
        with_pick(paths, &self.pick)
    }

    /// The extracted ExeFS of the manifest's version: `updates/<version>/exefs`, or `base/exefs` for version 0
    pub fn exefs_dir(&self) -> PathBuf {
        if self.version > 0 {
            self.dir
                .join("updates")
                .join(self.version.to_string())
                .join("exefs")
        } else {
            self.dir.join("base").join("exefs")
        }
    }
}

/// Every file of an open RomFS as (relative path, entry index, size), sorted by path (the order every other input is scanned in)
fn files(r: &DirectRomfs) -> Vec<(String, usize, u64)> {
    let name = |k: usize| {
        let e = &r.entries[k];
        let (a, b) = (
            e.name_off as usize,
            e.name_off as usize + e.name_len as usize,
        );
        String::from_utf8_lossy(r.names.get(a..b).unwrap_or(&[])).into_owned()
    };
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), 0usize)];
    while let Some((prefix, k)) = stack.pop() {
        let e = r.entries[k];
        for (j, kid) in r
            .entries
            .iter()
            .enumerate()
            .skip(e.first as usize)
            .take(e.size as usize)
        {
            let rel = if prefix.is_empty() {
                name(j)
            } else {
                format!("{prefix}/{}", name(j))
            };
            if kid.is_dir != 0 {
                stack.push((rel, j));
            } else {
                out.push((rel, j, kid.size));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// One RomFS file as a seekable reader
struct NxFile<'a> {
    r: &'a DirectRomfs,
    k: usize,
    len: u64,
    pos: u64,
}

impl Read for NxFile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let got = self
            .r
            .read(self.k, self.pos, buf)
            .map_err(io::Error::other)?;
        self.pos += got as u64;
        Ok(got)
    }
}

impl Seek for NxFile<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(o) => o as i128,
            SeekFrom::Current(o) => self.pos as i128 + o as i128,
            SeekFrom::End(o) => self.len as i128 + o as i128,
        };
        if p < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

/// A `kit!` archive: the index `files[i]`, then its parts where they are
fn scan_kit<R: Read + Seek>(
    open: &impl Fn(usize) -> R,
    files: &[(String, usize, u64)],
    i: usize,
    parts: &BTreeMap<u32, usize>,
    label: &str,
    collector: &mut ShaderCollector,
) -> Result<(), SplitError> {
    let index = read_bounded_vec(&mut open(i), "kit!", 0, files[i].2, DEFAULT_MAX_BLOB_BYTES)?;
    let mut kit = KitScan::new(&index, label)?;
    for (part, f) in kit.parts(parts)? {
        kit.scan_part(
            part,
            &mut open(f),
            files[f].2,
            collector,
            DEFAULT_MAX_BLOB_BYTES,
        )?;
    }
    Ok(())
}

fn scan_romfs(
    keys: &Keys,
    spec: &str,
    label_prefix: &str,
    collector: &mut ShaderCollector,
) -> Result<(), PnkError> {
    let r = DirectRomfs::open(spec, keys)
        .map_err(|e| PnkError::new("nsp_direct", format!("{spec}: {e}")))?;
    let split_err = |e: SplitError| PnkError::new("split", e.to_string());
    let files = files(&r);
    let open = |i: usize| {
        let (_, k, len) = files[i];
        BufReader::with_capacity(
            1 << 20,
            NxFile {
                r: &r,
                k,
                len,
                pos: 0,
            },
        )
    };
    let kits = KitArchives::find(files.iter().map(|f| f.0.as_str()), |i| {
        let mut head = Vec::with_capacity(4);
        NxFile {
            r: &r,
            k: files[i].1,
            len: files[i].2,
            pos: 0,
        }
        .take(4)
        .read_to_end(&mut head)?;
        Ok::<_, SplitError>(head.try_into().ok())
    })
    .map_err(split_err)?;
    for (i, (rel, _, size)) in files.iter().enumerate() {
        if kits.is_part(i) {
            continue;
        }
        let label = format!("{label_prefix}/{rel}");
        if let Some(parts) = kits.parts(i) {
            scan_kit(&open, &files, i, parts, &label, collector).map_err(split_err)?;
            continue;
        }
        scan_reader(
            open(i),
            *size,
            rel,
            &label,
            collector,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .map_err(split_err)?;
    }
    Ok(())
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, String)>) -> io::Result<()> {
    for ent in fs::read_dir(dir)? {
        let p = ent?.path();
        if p.is_dir() {
            collect_files(root, &p, out)?;
        } else if p.is_file() {
            out.push((
                p.clone(),
                p.strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/"),
            ));
        }
    }
    Ok(())
}

/// The split's scan of a direct dump folder: the ExeFS on disk, then the RomFS, then each add-on, as a `.nup` of the game is scanned
pub fn scan(dir: &Path, collector: &mut ShaderCollector) -> Result<(), PnkError> {
    let m = parse_manifest(dir)?;
    let exefs = m.exefs_dir();
    if !exefs.join("main").is_file() {
        return Err(PnkError::new(
            "nsp_direct",
            format!("{}: no extracted main", exefs.display()),
        ));
    }
    let keys = archives::import::romfs_keys().map_err(|e| PnkError::new("nsp_direct", e.0))?;
    let mut files = Vec::new();
    collect_files(&exefs, &exefs, &mut files)
        .map_err(|e| PnkError::new("io", format!("{}: {e}", exefs.display())))?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    for (abs, rel) in files {
        let label = if rel == "main" {
            "main".to_string()
        } else {
            format!("main/{rel}")
        };
        scan_file_path_with_label(&abs, &rel, &label, collector, DEFAULT_MAX_BLOB_BYTES)
            .map_err(|e| PnkError::new("split", e.to_string()))?;
    }
    scan_romfs(&keys, &m.romfs_spec(), "", collector)?;
    for (idx, file, pick) in &m.aoc {
        if file.is_file() {
            // as NspDirect.pythonAocPaths: an add-on whose file went is left out
            scan_romfs(
                &keys,
                &with_pick(format!("nsp:{}|aoc/{idx}", file.to_string_lossy()), pick),
                &format!("/aoc/{idx}"),
                collector,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_parses_as_nspdirect_java() {
        let d = std::env::temp_dir().join(format!("nspdirect-test-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(MANIFEST), "format\t1\ntitle_id\t0200000000001000\nversion\t1507328\nbase\t/x/b.nsp\nupdate\t/x/u.nsp\naoc\t2\t0200000000002002\t/x/d2.nsp\naoc\t1\t0200000000002001\t/x/d1.nsp\n").unwrap();
        let m = parse_manifest(&d).unwrap();
        assert_eq!(m.romfs_spec(), "nsp:/x/b.nsp|/x/u.nsp");
        assert_eq!(
            m.exefs_dir(),
            d.join("updates").join("1507328").join("exefs")
        );
        assert_eq!(
            m.aoc.iter().map(|a| a.0).collect::<Vec<_>>(),
            vec![1, 2],
            "add-ons by index"
        );
        fs::write(
            d.join(MANIFEST),
            "format\t1\nversion\t0\nbase\t/x/b.nsp\nupdate\t/x/b.nsp\n",
        )
        .unwrap();
        let m = parse_manifest(&d).unwrap();
        assert_eq!(
            m.romfs_spec(),
            "nsp:/x/b.nsp",
            "an update that is the base file is not given twice"
        );
        assert_eq!(m.exefs_dir(), d.join("base").join("exefs"));
        fs::write(d.join(MANIFEST), "format\t2\nbase\t/x/b.nsp\n").unwrap();
        assert!(parse_manifest(&d).is_err());
        fs::write(d.join(MANIFEST), "format\t1\n").unwrap();
        assert!(parse_manifest(&d).is_err(), "no base row");
        let pick = format!("0200000000001000/0/{}/-", "ab".repeat(16));
        let dlc = format!("0200000000001000/0/0200000000002001/{}", "cd".repeat(16));
        fs::write(d.join(MANIFEST), format!("format\t2\ntitle_id\t0200000000001000\nversion\t0\nbase\t/x/game.xci\npick\t{pick}\naoc\t1\t0200000000002001\t/x/d.nsp\t{dlc}\n")).unwrap();
        let m = parse_manifest(&d).unwrap();
        assert_eq!(m.romfs_spec(), format!("nsp:/x/game.xci|pick/{pick}"));
        assert_eq!(m.aoc[0].2, dlc);
        let _ = fs::remove_dir_all(&d);
    }
}
