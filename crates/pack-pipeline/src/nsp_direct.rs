// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// The shader split of a direct NSP/XCI dump folder (`nsp-direct.tsv`, written by libnximport's
// `nximport_extract_exefs`): the ExeFS lies extracted beside the manifest, the RomFS and the add-ons
// stay in the encrypted NSP/XCI files and are read through libnximport's direct RomFS reader
// (`nximport_romfs_*`, the same one `engine/peanuts/nsp_romfs.py` uses). The sources are named as a
// `.nup` of the same game names them: `main`, `main/<file>`, `/<RomFS path>`, `/aoc/<index>/<path>`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::fs;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use pnk_format::PnkError;
use shader_split::{
    DEFAULT_MAX_BLOB_BYTES, ShaderCollector, scan_file_path_with_label, scan_reader,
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

// ---- libnximport's direct RomFS reader (engine/peanuts/import/nximport.h) ----

#[repr(C)]
#[derive(Clone, Copy)]
struct NxRomfsEnt {
    size: u64,
    first: u64,
    name_off: u32,
    name_len: u16,
    is_dir: u8,
    pad: u8,
}

struct NxLib {
    last_error: unsafe extern "C" fn() -> *const c_char,
    open: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close: unsafe extern "C" fn(*mut c_void),
    count: unsafe extern "C" fn(*const c_void) -> u64,
    entries: unsafe extern "C" fn(*const c_void) -> *const NxRomfsEnt,
    names: unsafe extern "C" fn(*const c_void, *mut u64) -> *const c_char,
    read: unsafe extern "C" fn(*const c_void, u64, u64, *mut c_void, usize) -> i64,
}

#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        pub fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    pub const RTLD_NOW: c_int = 2;
}

impl NxLib {
    /// libnximport from `DM_NXIMPORT_LIB`, else `libnximport.so` (the APK's lib/, loaded in this process already when the app runs)
    #[cfg(unix)]
    fn load() -> Result<NxLib, PnkError> {
        let name = std::env::var("DM_NXIMPORT_LIB")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "libnximport.so".into());
        let c = CString::new(name.clone())
            .map_err(|_| PnkError::new("nsp_direct", "bad library name"))?;
        // SAFETY: dlopen with a NUL-terminated name; the handle is never closed (the library stays loaded for the process)
        let h = unsafe { dl::dlopen(c.as_ptr(), dl::RTLD_NOW) };
        if h.is_null() {
            return Err(PnkError::new("nsp_direct", format!("cannot load {name}")));
        }
        macro_rules! sym {
            ($n:literal, $t:ty) => {{
                // SAFETY: dlsym with a NUL-terminated name on the handle above
                let p = unsafe { dl::dlsym(h, concat!($n, "\0").as_ptr() as *const c_char) };
                if p.is_null() {
                    return Err(PnkError::new("nsp_direct", format!("{name} has no {}", $n)));
                }
                // SAFETY: a non-null function address whose C signature nximport.h declares as $t
                unsafe { std::mem::transmute::<*mut c_void, $t>(p) }
            }};
        }
        Ok(NxLib {
            last_error: sym!(
                "nximport_last_error",
                unsafe extern "C" fn() -> *const c_char
            ),
            open: sym!(
                "nximport_romfs_open",
                unsafe extern "C" fn(*const c_char) -> *mut c_void
            ),
            close: sym!("nximport_romfs_close", unsafe extern "C" fn(*mut c_void)),
            count: sym!(
                "nximport_romfs_count",
                unsafe extern "C" fn(*const c_void) -> u64
            ),
            entries: sym!(
                "nximport_romfs_entries",
                unsafe extern "C" fn(*const c_void) -> *const NxRomfsEnt
            ),
            names: sym!(
                "nximport_romfs_names",
                unsafe extern "C" fn(*const c_void, *mut u64) -> *const c_char
            ),
            read: sym!(
                "nximport_romfs_read",
                unsafe extern "C" fn(*const c_void, u64, u64, *mut c_void, usize) -> i64
            ),
        })
    }

    #[cfg(not(unix))]
    fn load() -> Result<NxLib, PnkError> {
        Err(PnkError::new(
            "nsp_direct",
            "a direct NSP dump is read through libnximport, which this build loads on Android and Linux only",
        ))
    }

    fn error(&self) -> String {
        // SAFETY: nximport_last_error returns NULL or a NUL-terminated thread-local string
        let p = unsafe { (self.last_error)() };
        if p.is_null() {
            "unknown error".into()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }
}

/// An open `NxRomfs` with its entry table and name pool copied out
struct NxRomfs<'a> {
    lib: &'a NxLib,
    h: *mut c_void,
    ents: Vec<NxRomfsEnt>,
    names: Vec<u8>,
}

impl<'a> NxRomfs<'a> {
    fn open(lib: &'a NxLib, spec: &str) -> Result<Self, PnkError> {
        let c = CString::new(spec).map_err(|_| PnkError::new("nsp_direct", "bad spec"))?;
        // SAFETY: NUL-terminated spec; a non-null handle is closed in Drop
        let h = unsafe { (lib.open)(c.as_ptr()) };
        if h.is_null() {
            return Err(PnkError::new(
                "nsp_direct",
                format!("{spec}: {}", lib.error()),
            ));
        }
        let mut r = NxRomfs {
            lib,
            h,
            ents: Vec::new(),
            names: Vec::new(),
        };
        // SAFETY: the entry table and the name pool live as long as the handle; copied here
        unsafe {
            let n = (lib.count)(h) as usize;
            let e = (lib.entries)(h);
            if n > 0 && !e.is_null() {
                r.ents = std::slice::from_raw_parts(e, n).to_vec();
            }
            let mut sz = 0u64;
            let p = (lib.names)(h, &mut sz);
            if sz > 0 && !p.is_null() {
                r.names = std::slice::from_raw_parts(p.cast::<u8>(), sz as usize).to_vec();
            }
        }
        Ok(r)
    }

    fn name(&self, k: usize) -> String {
        let e = &self.ents[k];
        let (a, b) = (
            e.name_off as usize,
            e.name_off as usize + e.name_len as usize,
        );
        String::from_utf8_lossy(self.names.get(a..b).unwrap_or(&[])).into_owned()
    }

    /// Every file as (relative path, entry index, size), sorted by path (the order every other input is scanned in)
    fn files(&self) -> Result<Vec<(String, usize, u64)>, PnkError> {
        let mut out = Vec::new();
        if self.ents.is_empty() {
            return Ok(out);
        }
        let mut stack = vec![(String::new(), 0usize, 0u32)];
        while let Some((prefix, k, depth)) = stack.pop() {
            let e = self.ents[k];
            if depth > 64 {
                return Err(PnkError::new("nsp_direct", "RomFS tree deeper than 64"));
            }
            let (first, count) = (e.first as usize, e.size as usize);
            if first
                .checked_add(count)
                .is_none_or(|end| end > self.ents.len())
            {
                return Err(PnkError::new(
                    "nsp_direct",
                    "RomFS entry table out of range",
                ));
            }
            if count > 0 && first <= k {
                return Err(PnkError::new(
                    "nsp_direct",
                    "RomFS entry table out of order",
                )); // the reader lists a folder's children after it
            }
            for j in first..first + count {
                let rel = if prefix.is_empty() {
                    self.name(j)
                } else {
                    format!("{prefix}/{}", self.name(j))
                };
                if self.ents[j].is_dir != 0 {
                    stack.push((rel, j, depth + 1));
                } else {
                    out.push((rel, j, self.ents[j].size));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

impl Drop for NxRomfs<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle came from nximport_romfs_open and is closed once
        unsafe { (self.lib.close)(self.h) }
    }
}

/// One RomFS file as a seekable reader
struct NxFile<'a, 'b> {
    r: &'b NxRomfs<'a>,
    k: usize,
    len: u64,
    pos: u64,
}

impl Read for NxFile<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min((self.len - self.pos) as usize);
        // SAFETY: buf is valid for `want` bytes; the handle is open while the reader borrows it
        let got = unsafe {
            (self.r.lib.read)(
                self.r.h,
                self.k as u64,
                self.pos,
                buf.as_mut_ptr() as *mut c_void,
                want,
            )
        };
        if got < 0 {
            return Err(io::Error::other(self.r.lib.error()));
        }
        self.pos += got as u64;
        Ok(got as usize)
    }
}

impl Seek for NxFile<'_, '_> {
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

fn scan_romfs(
    lib: &NxLib,
    spec: &str,
    label_prefix: &str,
    collector: &mut ShaderCollector,
) -> Result<(), PnkError> {
    let r = NxRomfs::open(lib, spec)?;
    for (rel, k, size) in r.files()? {
        let label = format!("{label_prefix}/{rel}");
        let f = BufReader::with_capacity(
            1 << 20,
            NxFile {
                r: &r,
                k,
                len: size,
                pos: 0,
            },
        ); // each read is a call into the C library
        scan_reader(f, size, &rel, &label, collector, DEFAULT_MAX_BLOB_BYTES)
            .map_err(|e| PnkError::new("split", e.to_string()))?;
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
    // the keys: libnximport reads DM_NX_KEYS itself when a direct RomFS opens (nx_direct.c ensure_keys_locked)
    let lib = NxLib::load()?;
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
    scan_romfs(&lib, &m.romfs_spec(), "", collector)?;
    for (idx, file, pick) in &m.aoc {
        if file.is_file() {
            // as NspDirect.pythonAocPaths: an add-on whose file went is left out
            scan_romfs(
                &lib,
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
