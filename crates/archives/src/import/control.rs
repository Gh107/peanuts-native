// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A title's control data: control.nacp with the game's name, publisher and version, and the icon.

use std::path::Path;

use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_with_limit};

use super::tree::{self, Node, Tree, read_whole};
use crate::nx::container::Container;
use crate::nx::keys::Keys;
use crate::nx::nca::{FS_ROMFS, Nca};
use crate::nx::titles::Title;
use crate::nx::{Result, nx_err};

/// The largest icon taken: what the readers take (LibraryScanner's 4 MiB for an icon file)
const ICON_MAX: u64 = 4 << 20;

struct Control {
    nca: Nca,
    sec: usize,
    tree: Tree,
}

/// None: the title has no control NCA
fn open_nca(c: &Container, t: &Title, keys: &Keys) -> Result<Option<Nca>> {
    if t.control.is_empty() {
        return Ok(None);
    }
    let name = format!("{}.nca", t.control);
    let e = c
        .find(&name)
        .ok_or_else(|| nx_err!("control NCA {name} not in {}", c.path))?;
    Nca::open(c, e, keys).map(Some)
}

fn open_tree(mut nca: Nca) -> Result<Option<Control>> {
    let Some(sec) = nca.find_section(FS_ROMFS) else {
        return Ok(None);
    };
    nca.prepare(sec)?;
    let tree = tree::romfs(&nca, sec)?;
    Ok(Some(Control { nca, sec, tree }))
}

/// Nothing when there is none or it cannot be read
fn open(c: &Container, t: &Title, keys: &Keys) -> Option<Control> {
    open_tree(open_nca(c, t, keys).ok()??).ok()?
}

impl Control {
    fn read(&self, f: &Node, max: u64) -> Result<Vec<u8>> {
        read_whole(&self.nca, self.sec, f, max)
    }

    /// The icon in American English, else the first of any language
    fn icon(&self) -> Option<&Node> {
        self.tree.find("icon_AmericanEnglish.dat").or_else(|| {
            self.tree
                .top()
                .find(|n| n.name.starts_with(b"icon_") && !n.is_dir)
        })
    }

    fn nacp(&self) -> Option<Vec<u8>> {
        let f = self
            .tree
            .file("control.nacp")
            .filter(|f| f.size >= 0x3000)?;
        self.read(f, 0x4000).ok()
    }
}

/// What a title is called, as the control.nacp has it (UTF-8, unchecked)
#[derive(Clone, Default)]
pub struct Labels {
    pub name: Vec<u8>,
    pub publisher: Vec<u8>,
}

/// Up to `max` bytes before a NUL
fn field(b: &[u8], max: usize) -> Vec<u8> {
    let b = &b[..b.len().min(max)];
    b[..b.iter().position(|&x| x == 0).unwrap_or(b.len())].to_vec()
}

/// The first title entry with a name (entry 0 is American English)
fn first_title(nacp: &[u8]) -> Option<Labels> {
    // A control.nacp of system 20.0.0 and later may hold its titles deflated: the byte at 0x3215 is 1, the first two bytes are the deflated length and
    // the raw deflate stream that follows inflates to 32 entries of 0x300 bytes (Breath of the Wild 1.9.0's update). Read as plain text they are noise
    let inflated;
    let entries = if nacp.get(0x3215) == Some(&1) {
        let n = usize::from(u16::from_le_bytes([nacp[0], nacp[1]]));
        if n == 0 || n > 0x3000 - 2 {
            return None;
        }
        // as much as there is of it, but not after damaged bytes
        inflated = match decompress_to_vec_with_limit(&nacp[2..2 + n], 0x6000) {
            Ok(b) => b,
            Err(e) if e.status != TINFLStatus::Failed => e.output,
            Err(_) => return None,
        };
        &inflated[..]
    } else {
        &nacp[..16 * 0x300]
    };
    let e = entries.chunks_exact(0x300).find(|e| e[0] != 0)?;
    Some(Labels {
        name: field(&e[..0x200], 255),
        publisher: field(&e[0x200..], 255),
    })
}

/// The title's name and publisher; empty without control data
pub fn labels(c: &Container, t: &Title, keys: &Keys) -> Labels {
    open(c, t, keys)
        .and_then(|c| first_title(&c.nacp()?))
        .unwrap_or_default()
}

/// What a package of the .nup keeps of its title's control data (nup.rs): empty is what there is not
#[derive(Default)]
pub struct ForPackage {
    pub nacp: Vec<u8>,
    pub version: Vec<u8>,
    pub icon: Vec<u8>,
    pub labels: Labels,
}

pub fn for_package(c: &Container, t: &Title, keys: &Keys) -> ForPackage {
    let mut out = ForPackage::default();
    let Some(c) = open(c, t, keys) else {
        return out;
    };
    if let Some(nacp) = c.nacp() {
        out.labels = first_title(&nacp).unwrap_or_default();
        // the display version: text at 0x3060, at most 16 bytes; taken only when it is printable ASCII
        let v = nacp.get(0x3060..0x3070).map_or(vec![], |v| field(v, 16));
        if v.iter().all(|b| (0x20..0x7F).contains(b)) {
            out.version = v;
        }
        out.nacp = nacp;
    }
    let icon = c.icon().filter(|f| !f.is_dir && f.size >= 8);
    if let Some(b) = icon.and_then(|f| c.read(f, ICON_MAX).ok()) {
        // an image by its first bytes (SPEC asks readers to check them): a JPEG, as the console's are, or a PNG
        if b.starts_with(&[0xFF, 0xD8]) || b.starts_with(b"\x89PNG\r\n\x1a\n") {
            out.icon = b;
        }
    }
    out
}

/// control.nacp, handed to `take` with the NCA and section it is in
pub fn nacp_file(
    c: &Container,
    t: &Title,
    keys: &Keys,
    take: impl FnOnce(&Nca, usize, &Node) -> Result<()>,
) -> Result<()> {
    let Some(c) = open(c, t, keys) else {
        return Ok(());
    };
    match c.tree.file("control.nacp") {
        Some(f) if (1..=1 << 20).contains(&f.size) => take(&c.nca, c.sec, f),
        _ => Ok(()),
    }
}

/// The icon of title `id` (None: of the first title that has control data) as a PNG file
pub fn icon(
    c: &Container,
    titles: &[Title],
    id: Option<u64>,
    keys: &Keys,
    png: &Path,
) -> Result<()> {
    let wanted = id.map_or("any title".into(), |id| format!("{id:016x}"));
    let none = || nx_err!("{}: no control data (icon) for {wanted}", c.path);
    let mut nca = None;
    for t in titles
        .iter()
        .filter(|t| id.is_none_or(|id| t.title_id == id))
    {
        nca = open_nca(c, t, keys).ok().flatten();
        if nca.is_some() || id.is_some() {
            break;
        }
    }
    let ctl = open_tree(nca.ok_or_else(none)?)?.ok_or_else(none)?;
    let f = ctl
        .icon()
        .ok_or_else(|| nx_err!("{}: the control data has no icon", c.path))?;
    super::icon::jpeg_to_png(&ctl.read(f, ICON_MAX)?, png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_plain_and_deflated() {
        let mut plain = vec![0u8; 0x4000];
        plain[0x300..0x305].copy_from_slice(b"Spiel");
        plain[0x500..0x504].copy_from_slice(b"Haus");
        let t = first_title(&plain).unwrap();
        assert_eq!(
            (&t.name[..], &t.publisher[..]),
            (&b"Spiel"[..], &b"Haus"[..])
        );
        assert!(first_title(&vec![0; 0x4000]).is_none());

        let mut table = plain[..0x6000.min(plain.len())].to_vec();
        table.resize(0x6000, 0);
        let z = miniz_oxide::deflate::compress_to_vec(&table, 6);
        let mut deflated = vec![0u8; 0x4000];
        deflated[..2].copy_from_slice(&(z.len() as u16).to_le_bytes());
        deflated[2..2 + z.len()].copy_from_slice(&z);
        deflated[0x3215] = 1;
        assert_eq!(first_title(&deflated).unwrap().name, b"Spiel");
        deflated[0] = 0xFF;
        deflated[1] = 0xFF;
        assert!(
            first_title(&deflated).is_none(),
            "a length past the title table"
        );
        deflated[0] = 1;
        deflated[1] = 0;
        assert!(first_title(&deflated).is_none(), "one byte of a stream");
    }
}
