// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shared system fonts out of a firmware, and what else of it the app uses:
//! - FontStandard 0100000000000811 (standard.ttf) and FontNintendoExtended 0100000000000810 (nintendo_ext.ttf): both are needed.
//! - The Chinese and Korean fonts, written beside them: a game set to one of those languages asks the console for them (types 1 to 4 of the shared font
//!   service) and drew most characters as "?" with the standard font (Pokemon Shield with a Chinese save).
//! - MiiModel 0100000000000802, for the host's MountSystemData (Mario Kart 8 Deluxe builds its Mii heads from it), into <fonts dir>/../miimodel.
//! - AvatarImage 010000000000080A, the console's own profile pictures: its RomFS keeps them as chara/*.szs, each a Yaz0-packed 256 x 256 RGBA picture, which
//!   go to <fonts dir>/../avatar/chara (dev.peanuts.users.FirmwarePictures unpacks them when shown).
//!
//! A firmware without the last three still gives the two fonts. Everything is decoded first: a rejected import replaces no installed font (issue #22).

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use super::tree::{Node, Tree, read_whole, romfs, text};
use super::{disk, keys, zip};
use crate::nx::container::{Container, Entry, Kind, open_file};
use crate::nx::keys::Keys;
use crate::nx::nca::{FS_ROMFS, Nca};
use crate::nx::read_at::{ReadAt, os_text, u32le};
use crate::nx::{NxError, Result, nx_err};

const EXTENDED: u64 = 0x0100_0000_0000_0810;
const STANDARD: u64 = 0x0100_0000_0000_0811;
const KOREAN: u64 = 0x0100_0000_0000_0812;
const TRADITIONAL: u64 = 0x0100_0000_0000_0813;
const SIMPLIFIED: u64 = 0x0100_0000_0000_0814;
const MII_MODEL: u64 = 0x0100_0000_0000_0802;
const AVATARS: u64 = 0x0100_0000_0000_080A;

const NAMES: [&str; 6] = [
    "standard.ttf",
    "nintendo_ext.ttf",
    "cjk_sc.ttf",
    "cjk_sc_ext.ttf",
    "cjk_tc.ttf",
    "cjk_kr.ttf",
];
const FONT_MAX: u64 = 64 << 20;

type Files = Vec<(String, Vec<u8>)>;

struct Scan {
    keys: Arc<Keys>,
    ncas: usize,
    /// In the order of NAMES
    fonts: [Option<Vec<u8>>; 6],
    /// Why the standard and the extended font could not be read where they are: not a missing archive (issue #22)
    why: [Option<String>; 2],
    mii: Option<Files>,
    avatars: Option<Files>,
}

/// A .bfttf's font: every word XORed, a magic and the font's length before it
fn bfttf(n: &Nca, sec: usize, f: &Node) -> Result<Vec<u8>> {
    let mut b = read_whole(n, sec, f, FONT_MAX)?;
    for w in b.chunks_exact_mut(4) {
        for (b, k) in w.iter_mut().zip(0x0618_6249u32.to_le_bytes()) {
            *b ^= k;
        }
    }
    let magic = if b.len() < 8 { 0 } else { u32le(&b, 0) };
    if magic != 0x1802_9a7f {
        let name = text(&f.name);
        return Err(nx_err!("{name}: not a bfttf (magic {magic:08x})"));
    }
    let len = u32le(&b, 4) as usize;
    b.drain(..8);
    b.truncate(len);
    Ok(b)
}

fn is_font(n: &Node) -> bool {
    !n.is_dir && n.name.len() > 5 && n.name.ends_with(b".bfttf")
}

/// A name from the firmware becomes a path: only a plain one is taken (no separator, not . or ..)
fn plain_name(n: &Node) -> Option<String> {
    let s = std::str::from_utf8(&n.name).ok()?;
    let plain = !s.is_empty() && s.len() < 64 && s != "." && s != ".." && !s.contains(['/', '\\']);
    plain.then(|| s.to_string())
}

impl Scan {
    /// Nothing left to look for
    fn all(&self) -> bool {
        self.fonts.iter().all(Option::is_some) && self.mii.is_some() && self.avatars.is_some()
    }

    /// The NCA at `off` of a file, `size` bytes, when it is one of ours. One that does not read as an NCA is passed over
    fn nca(&mut self, file: Arc<dyn ReadAt>, off: u64, size: u64) -> Result<()> {
        self.ncas += 1;
        let c = Container {
            path: String::new(),
            file,
            kind: Kind::BareNca,
            entries: Vec::new(),
            tickets: Vec::new(),
            personal: 0,
        };
        let e = Entry {
            name: "nca".into(),
            off,
            size,
        };
        let Ok(mut n) = Nca::open(&c, &e, &self.keys) else {
            return Ok(());
        };
        let id = n.title_id;
        if !(MII_MODEL..=SIMPLIFIED).contains(&id) {
            return Ok(());
        }
        // The same title also has a metadata NCA: only the archive with RomFS can hold its font
        let Some(sec) = n.find_section(FS_ROMFS) else {
            return Ok(());
        };
        let tree = if n.key_ok() {
            n.prepare(sec).and_then(|()| romfs(&n, sec))
        } else {
            Err(NxError(n.key_why.clone()))
        };
        let tree = match tree {
            Ok(t) => t,
            Err(e) => {
                match id {
                    STANDARD => self.why[0] = Some(e.0),
                    EXTENDED => self.why[1] = Some(e.0),
                    _ => {}
                }
                return Ok(());
            }
        };
        match id {
            STANDARD | EXTENDED => self.needed_font(&n, sec, &tree)?,
            SIMPLIFIED | TRADITIONAL | KOREAN => self.cjk_fonts(&n, sec, &tree),
            MII_MODEL if self.mii.is_none() => {
                let files = tree.top().filter(|f| !f.is_dir);
                self.mii = small_files(&n, sec, files, 16, 64 << 20);
            }
            AVATARS if self.avatars.is_none() => {
                let chara = tree.find("chara").filter(|d| d.is_dir);
                let files = chara.into_iter().flat_map(|d| &d.kids);
                let files = files
                    .map(|&k| &tree.nodes[k])
                    .filter(|f| !f.is_dir && f.name.len() > 4 && f.name.ends_with(b".szs"));
                self.avatars = small_files(&n, sec, files, 256, 4 << 20);
            }
            _ => {}
        }
        Ok(())
    }

    fn needed_font(&mut self, n: &Nca, sec: usize, tree: &Tree) -> Result<()> {
        let slot = usize::from(n.title_id == EXTENDED);
        if self.fonts[slot].is_some() {
            return Ok(());
        }
        let named = |f: &&Node| {
            let s = text(&f.name);
            if slot == 0 {
                s.contains("std")
            } else {
                s.contains("ext_") && !s.contains("ext2")
            }
        };
        let fonts = || tree.top().filter(|f| is_font(f));
        if let Some(f) = fonts().find(named).or_else(|| fonts().next()) {
            self.fonts[slot] = Some(bfttf(n, sec, f)?);
        }
        Ok(())
    }

    fn cjk_fonts(&mut self, n: &Nca, sec: usize, tree: &Tree) {
        for f in tree.top().filter(|f| is_font(f)) {
            let slot = match n.title_id {
                // the simplified Chinese title holds two: ..._org_zh-cn_... and ..._ext_zh-cn_...
                SIMPLIFIED if text(&f.name).contains("ext_") => 3,
                SIMPLIFIED => 2,
                TRADITIONAL => 4,
                _ => 5,
            };
            if self.fonts[slot].is_none() {
                self.fonts[slot] = bfttf(n, sec, f).ok();
            }
        }
    }

    fn file(&mut self, path: &Path) -> Result<()> {
        let Ok(c) = Container::open(path, &self.keys) else {
            return Ok(()); // not an NCA we can read
        };
        match (c.kind, c.entries.first()) {
            (Kind::BareNca, Some(e)) => self.nca(c.file.clone(), e.off, e.size),
            _ => Ok(()),
        }
    }

    /// *.nca files in a folder and up to three levels below it (Eden's nand/system/Contents/registered, or a flat folder); a <id>.nca/00 too
    fn folder(&mut self, dir: &Path, depth: u32) -> Result<()> {
        let Ok(all) = std::fs::read_dir(dir) else {
            return Ok(());
        };
        for e in all.flatten() {
            if self.all() {
                break;
            }
            let (p, name) = (e.path(), e.file_name());
            let name = name.to_string_lossy();
            let Ok(m) = std::fs::metadata(&p) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let nca = name.len() > 4 && name.to_ascii_lowercase().ends_with(".nca");
            if m.is_file() && nca {
                self.file(&p)?;
            } else if m.is_dir() && nca {
                self.file(&p.join("00"))?;
            } else if m.is_dir() && depth < 3 {
                self.folder(&p, depth + 1)?;
            }
        }
        Ok(())
    }

    /// The same NCAs flat in a .zip. A stored member is read where it lies in the zip. A deflated one is a stream that must be inflated before anything can
    /// look at its header, into one scratch file in `out`; most firmware zips store their members, as the NCAs in them are encrypted
    fn zip(&mut self, path: &Path, out: &Path) -> Result<()> {
        let f = open_file(path)?;
        let members = zip::ncas(&f, &path.display().to_string())?;
        let f: Arc<dyn ReadAt> = Arc::new(f);
        for m in members {
            if self.all() {
                break;
            }
            match m.method {
                0 => self.nca(f.clone(), m.off, m.size)?,
                8 => {
                    let tmp = out.join(".fontscan.tmp");
                    let done = inflate_to(&*f, &m, &tmp).and_then(|()| self.file(&tmp));
                    let _ = std::fs::remove_file(&tmp);
                    done?;
                }
                _ => {} // another method: one odd member is no reason to fail the scan
            }
        }
        Ok(())
    }
}

/// At most `most` files with plain names, or None: there is none, or not all can be read
fn small_files<'a>(
    n: &Nca,
    sec: usize,
    files: impl Iterator<Item = &'a Node>,
    most: usize,
    max: u64,
) -> Option<Files> {
    let mut out = Files::new();
    for (f, name) in files.filter_map(|f| Some((f, plain_name(f)?))) {
        if out.len() == most {
            return None;
        }
        out.push((name, read_whole(n, sec, f, max).ok()?));
    }
    (!out.is_empty()).then_some(out)
}

fn inflate_to(zip: &dyn ReadAt, m: &zip::Member, tmp: &Path) -> Result<()> {
    let cannot = |e: io::Error| nx_err!("cannot create {}: {}", tmp.display(), os_text(&e));
    let mut out = File::create(tmp).map_err(cannot)?;
    let mut state = InflateState::new_boxed(DataFormat::Raw);
    let (mut input, mut have, mut read) = (vec![0u8; 1 << 16], 0..0, 0u64);
    let mut buf = vec![0u8; 1 << 16];
    let failed = |e: MZError| nx_err!("zip: inflate failed (zlib code {})", e as i32);
    loop {
        if have.is_empty() {
            let k = (m.packed - read).min(input.len() as u64) as usize;
            if k == 0 {
                return Err(failed(MZError::Buf)); // no more of it before the stream's end: truncated
            }
            zip.read_at(m.off + read, &mut input[..k])?;
            read += k as u64;
            have = 0..k;
        }
        let r = inflate(&mut state, &input[have.clone()], &mut buf, MZFlush::None);
        have.start += r.bytes_consumed;
        out.write_all(&buf[..r.bytes_written])
            .map_err(|e| nx_err!("write failed: {}", os_text(&e)))?;
        match r.status.map_err(failed)? {
            MZStatus::StreamEnd => return Ok(()),
            _ if r.bytes_consumed == 0 && r.bytes_written == 0 && !have.is_empty() => {
                return Err(failed(MZError::Data));
            }
            _ => {}
        }
    }
}

/// A set of files into <fonts dir>/../<sub>, through <sub>.tmp: the folder that was there is replaced only by a complete one. Not needed, so no error
fn write_set(out: &Path, sub: &str, files: &Files) -> io::Result<()> {
    let parent = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let (dir, tmp) = (parent.join(sub), parent.join(format!("{sub}.tmp")));
    if let Some(up) = dir.parent() {
        disk::make_dir(up)?;
    }
    disk::make_dir(&tmp)?;
    let done = files
        .iter()
        .try_for_each(|(name, b)| std::fs::write(tmp.join(name), b))
        .and_then(|()| {
            disk::remove_tree(&dir);
            disk::rename(&tmp, &dir)
        });
    if done.is_err() {
        disk::remove_tree(&tmp);
    }
    done
}

/// The fonts of `firmware`, a folder of NCAs or a .zip of them, into `out`
pub fn firmware_fonts(firmware: &Path, out: &Path) -> Result<()> {
    let from = firmware.display();
    let mut scan = Scan {
        keys: keys()?,
        ncas: 0,
        fonts: Default::default(),
        why: [None, None],
        mii: None,
        avatars: None,
    };
    let m =
        std::fs::metadata(firmware).map_err(|e| nx_err!("cannot open {from}: {}", os_text(&e)))?;
    if !m.is_dir() && !m.is_file() {
        return Err(nx_err!("{from} is neither a folder nor a file"));
    }
    disk::make_dir(out).map_err(|e| nx_err!("cannot create {}: {}", out.display(), os_text(&e)))?;
    if m.is_dir() {
        scan.folder(firmware, 0)?;
    } else {
        scan.zip(firmware, out)?;
    }
    let (std, ext) = (scan.fonts[0].is_some(), scan.fonts[1].is_some());
    if !std || !ext {
        for (i, what) in [
            "FontStandard 0100000000000811",
            "FontNintendoExtended 0100000000000810",
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(why) = scan.why[i].as_ref().filter(|_| scan.fonts[i].is_none()) {
                return Err(nx_err!(
                    "{from}: cannot read {what} from the firmware: {why}. Check that your keys match this firmware."
                ));
            }
        }
        let is = |there| if there { "ok" } else { "missing" };
        let none = if scan.ncas != 0 {
            "the shared font archives were"
        } else {
            "no NCA files"
        };
        return Err(nx_err!(
            "{from}: {none} not found among {} NCAs (FontStandard 0100000000000811 {}, FontNintendoExtended 0100000000000810 {})",
            scan.ncas,
            is(std),
            is(ext)
        ));
    }
    // Both are readable: only now may their output replace the installed files. Each font is written beside its name first and takes the name only once all
    // are written: a full disk or a stop half-way leaves the installed fonts as they were
    let fonts = || {
        let all = NAMES.iter().zip(&scan.fonts);
        all.filter_map(|(n, b)| Some((out.join(n), out.join(format!("{n}.tmp")), b.as_ref()?)))
    };
    let mut done = fonts().try_for_each(|(_, tmp, b)| {
        let mut f = File::create(&tmp)
            .map_err(|e| nx_err!("cannot write {}: {}", tmp.display(), os_text(&e)))?;
        f.write_all(b)
            .map_err(|_| nx_err!("write failed: {}", tmp.display()))
    });
    for (path, tmp, _) in fonts() {
        if done.is_ok() {
            done = disk::rename(&tmp, &path)
                .map_err(|e| nx_err!("cannot replace {}: {}", path.display(), os_text(&e)));
        }
        if done.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    done?;
    for (sub, files) in [("miimodel", &scan.mii), ("avatar/chara", &scan.avatars)] {
        if let Some(files) = files {
            let _ = write_set(out, sub, files);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fonts_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_plain_names_become_paths() {
        let node = |name: &[u8]| Node {
            name: name.to_vec(),
            ..Default::default()
        };
        assert_eq!(plain_name(&node(b"a.dat")).as_deref(), Some("a.dat"));
        let long = [b'a'; 64];
        for bad in [&b""[..], b".", b"..", b"a/b", b"..\\x", b"\xff", &long] {
            assert_eq!(plain_name(&node(bad)), None);
        }
    }

    #[test]
    fn a_deflated_member() {
        let dir = folder("member");
        let tmp = dir.join("t");
        let plain: Vec<u8> = (0..300_000u64).map(|i| ((i * i) >> 7) as u8).collect();
        let z = miniz_oxide::deflate::compress_to_vec(&plain, 6);
        let mut m = zip::Member {
            off: 3,
            packed: z.len() as u64,
            size: plain.len() as u64,
            method: 8,
        };
        let mut file = b"zip".to_vec();
        file.extend(&z);
        inflate_to(&file, &m, &tmp).unwrap();
        assert_eq!(std::fs::read(&tmp).unwrap(), plain);
        m.packed -= 9;
        let e = inflate_to(&file, &m, &tmp).unwrap_err();
        assert_eq!(e.0, "zip: inflate failed (zlib code -5)");
        file[3] = 0xff; // a block type there is none of
        let e = inflate_to(&file, &m, &tmp).unwrap_err();
        assert_eq!(e.0, "zip: inflate failed (zlib code -3)");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_set_replaces_the_folder_whole() {
        let dir = folder("set");
        let (out, set) = (dir.join("fonts"), dir.join("miimodel"));
        std::fs::create_dir(&set).unwrap();
        std::fs::write(set.join("old"), "old").unwrap();
        // a file that cannot be written: the folder stays as it was
        let files = |names: &[&str]| names.iter().map(|n| (n.to_string(), vec![1])).collect();
        write_set(&out, "miimodel", &files(&["a", "no/such"])).unwrap_err();
        assert!(set.join("old").exists() && !dir.join("miimodel.tmp").exists());
        write_set(&out, "miimodel", &files(&["a", "b"])).unwrap();
        assert!(!set.join("old").exists() && set.join("a").exists() && set.join("b").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
