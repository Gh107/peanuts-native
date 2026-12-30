// SPDX-License-Identifier: GPL-3.0-only
// The rules and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! From a guest path to a path of the host. Horizon's names are case-sensitive and a phone's storage may not be: every component is looked up
//! exactly by its guest name. Only when a name collides on the host is another physical name taken (`.dm-case-<n>`), with the guest name
//! in an attribute of the entry. The copies of a save keep it, so a Commit needs no table, and no listing shows the physical name.

use super::mounts::{Mount, Table, matches};
use super::sys::{self, Dir, Sys, c, cut, exists};
use super::{PATH_MAX, die, show};
use crate::fs_paths::{self, PN_FS_TOO_LONG};
use rt_config::log::log;
use std::collections::HashMap;
use std::ffi::{CStr, c_int};

/// Horizon's longest name and its NUL.
pub const NAME_MAX: usize = 0x301;
/// The name existing saves carry.
const GUEST_NAME: &CStr = c"org.d2rmobile.guest-name";

/// The guest's name of an entry of `folder`. Only a name chosen at a collision has the attribute, so no other entry costs a system call: that was
/// seconds for the 216,000 entries Engage walks at boot.
pub fn guest_name(folder: &[u8], physical: &[u8]) -> Sys<Vec<u8>> {
    if !physical.starts_with(b".dm-case-") {
        return Ok(cut(physical, NAME_MAX).to_vec());
    }
    let path = [folder, b"/", physical].concat();
    match sys::attribute(cut(&path, 1280), GUEST_NAME) {
        Err(libc::ENODATA) => Ok(physical.to_vec()),
        // (a name is a C string)
        name => name.map(|n| n.split(|&b| b == 0).next().unwrap_or_default().to_vec()),
    }
}

/// Where a name lies in the pool.
#[derive(Clone, Copy)]
struct Span(u32, u32);

/// The entries of a folder that never changes, by guest name.
struct Index {
    pool: Vec<u8>,
    names: Vec<(Span, Span)>,
}

impl Index {
    fn text(&self, at: Span) -> &[u8] {
        &self.pool[at.0 as usize..][..at.1 as usize]
    }

    fn put(&mut self, name: &[u8]) -> Span {
        let Ok(at) = u32::try_from(self.pool.len()) else {
            die(format_args!("directory index allocation failed"));
        };
        self.pool.extend_from_slice(name);
        Span(at, name.len() as u32)
    }

    /// `None` when the folder cannot be read whole: it is then searched entry by entry.
    fn read(folder: &[u8]) -> Option<Self> {
        let (pool, names) = (Vec::new(), Vec::new());
        let mut index = Self { pool, names };
        for (physical, _) in Dir::open(folder).ok()? {
            let physical = physical.to_bytes();
            let guest = guest_name(folder, physical).ok()?;
            let at = index.put(&guest);
            let same = guest == physical;
            let physical = if same { at } else { index.put(physical) };
            index.names.push((at, physical));
        }
        let mut names = std::mem::take(&mut index.names);
        names.sort_unstable_by(|a, b| index.text(a.0).cmp(index.text(b.0)));
        index.names = names;
        Some(index)
    }

    fn physical(&self, guest: &[u8]) -> Option<&[u8]> {
        let at = self.names.binary_search_by(|n| self.text(n.0).cmp(guest));
        Some(self.text(self.names[at.ok()?].1))
    }
}

/// The indexes of the folders of read-only mounts (a RomFS, a save that fell back to read-only), each made at its first lookup. Engage's
/// voice banks have 38,000 entries in one folder, and walking its RomFS at boot, entry by entry in each of 9,680 folders, was 17 s of
/// black screen, all with the path lock held.
#[derive(Default)]
pub struct Indexes(HashMap<Vec<u8>, Index>);

impl Indexes {
    fn of(&mut self, folder: &[u8]) -> Option<&Index> {
        if !self.0.contains_key(folder) {
            self.0.insert(folder.to_vec(), Index::read(folder)?);
        }
        self.0.get(folder)
    }

    /// `folder` becomes its entry `name`. `create`: the entry need not be there. `fixed`: the folder never changes.
    fn enter(&mut self, folder: &mut Vec<u8>, name: &[u8], create: bool, fixed: bool) -> Sys {
        if fixed
            && !create
            && let Some(index) = self.of(folder)
        {
            let physical = index.physical(name).ok_or(libc::ENOENT)?;
            return append(folder, physical);
        }
        let mut physical = None;
        for (entry, _) in Dir::open(folder)? {
            if guest_name(folder, entry.to_bytes())? == name {
                physical = Some(entry.into_bytes());
                break;
            }
        }
        let physical = match physical {
            Some(physical) => physical,
            None if !create => return Err(libc::ENOENT),
            None => free_name(folder, name)?,
        };
        append(folder, &physical)
    }

    /// The path of `rest`, a guest path behind its mount name, under `root`.
    pub fn under(&mut self, root: &[u8], mut rest: &[u8], fixed: bool) -> Sys<Vec<u8>> {
        let mut path = cut(root, PATH_MAX).to_vec();
        while let Some(part) = fs_paths::next_part(&mut rest, NAME_MAX) {
            self.enter(&mut path, part.map_err(errno_of)?.0, false, fixed)?;
        }
        Ok(path)
    }

    /// The first of a mount's folders that has `rest`. On the SD card what the game wrote itself comes before the mods' copies.
    pub fn overlay(&mut self, m: &Mount, rest: &[u8]) -> Sys<Vec<u8>> {
        let there = |path: Sys<Vec<u8>>| path.ok().filter(|p| exists(p));
        if !m.read_only
            && m.image.is_none()
            && let Some(path) = there(self.under(&m.dir, rest, false))
        {
            return Ok(path);
        }
        // A mod library's other file is served only when an overlay folder has it.
        let other = crate::mods::rom_redirect(&c(rest));
        for rest in other.iter().map(|o| o.to_bytes()).chain([rest]) {
            for root in roots(&m.overlay) {
                if let Some(path) = there(self.under(root, rest, true)) {
                    return Ok(path);
                }
            }
        }
        // An image's own files are looked up in the image (image.rs)
        if m.image.is_none()
            && let Some(path) = there(self.under(&m.dir, rest, m.read_only))
        {
            return Ok(path);
        }
        Err(libc::ENOENT)
    }
}

/// The folders of a list (`a:b`).
pub fn roots(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    list.split(|&b| b == b':').filter(|root| !root.is_empty())
}

pub fn errno_of(refused: c_int) -> c_int {
    if refused == PN_FS_TOO_LONG {
        libc::ENAMETOOLONG
    } else {
        libc::ENOENT
    }
}

fn append(folder: &mut Vec<u8>, name: &[u8]) -> Sys {
    if folder.len() + name.len() + 2 > PATH_MAX {
        return Err(libc::ENAMETOOLONG);
    }
    folder.push(b'/');
    folder.extend_from_slice(name);
    Ok(())
}

/// The physical name for a new entry: its own, unless the storage finds another entry by it.
fn free_name(folder: &[u8], name: &[u8]) -> Sys<Vec<u8>> {
    let mut physical = name.to_vec();
    let mut n = 0u32;
    loop {
        let path = [folder, b"/", &physical].concat();
        match sys::lstat(cut(&path, 1280)) {
            Ok(_) => n = n.wrapping_add(1),
            Err(libc::ENOENT) => return Ok(physical),
            Err(e) => return Err(e),
        }
        physical = format!(".dm-case-{n}").into_bytes();
    }
}

/// What a lookup is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum For {
    Reading,
    /// The last component need not be there.
    Creating,
    /// A write to an entry that is there: on the SD card only in the game's own folder, so a mod's file never changes.
    Writing,
}

pub struct Found {
    pub path: Vec<u8>,
    pub read_only: bool,
}

impl Table {
    /// The host's path of a guest path, or the errno and whether its mount is read-only.
    pub fn find(&mut self, path: &[u8], why: For) -> Result<Found, (c_int, bool)> {
        let path = fs_paths::forward(path, PATH_MAX);
        let m = self.mounts.iter().find(|m| matches(m, &path));
        let m = m.ok_or((libc::ENOENT, false))?;
        let read_only = m.read_only;
        let mut find = || {
            let rest = &path[m.name.len() + 1..];
            let rest = fs_paths::normalized(rest, PATH_MAX).map_err(errno_of)?;
            if !m.overlay.is_empty() && (why == For::Reading || (why == For::Writing && read_only))
            {
                return self.indexes.overlay(m, &rest);
            }
            let (mut out, mut rest) = (m.dir.clone(), &rest[..]);
            while let Some(part) = fs_paths::next_part(&mut rest, NAME_MAX) {
                let (name, last) = part.map_err(errno_of)?;
                let create = why == For::Creating && last;
                self.indexes.enter(&mut out, name, create, read_only)?;
            }
            Ok(out)
        };
        let path = find().map_err(|e| (e, read_only))?;
        Ok(Found { path, read_only })
    }

    /// An entry the game sees on the SD card, a mod's too: creating it answers "already exists", as on a console.
    pub fn seen_on_card(&mut self, path: &[u8]) -> bool {
        let card = |m: &Mount| !m.overlay.is_empty() && !m.read_only && matches(m, path);
        self.mounts.iter().any(card) && self.find(path, For::Reading).is_ok_and(|f| exists(&f.path))
    }

    /// For a write-open of an SD card file only a mod has: the game gets its own copy in its folder, as it reads now, and the mod's file stays as
    /// installed.
    pub fn copy_up(&mut self, path: &[u8]) -> Sys<Vec<u8>> {
        let from = self.find(path, For::Reading).map_err(|e| e.0)?.path;
        if !sys::stat(&from)?.is_file {
            return Err(libc::EISDIR);
        }
        // Its folders are there: the mods' folders are made in the card's own folder at the mount.
        let to = self.find(path, For::Creating).map_err(|e| e.0)?.path;
        // Copied under a temporary name and renamed: a process killed in the middle leaves no cut-off copy that hides the mod's file.
        let part = [&to[..], b".dm-copy"].concat();
        let _ = sys::unlink(&part);
        copy(&from, &part).and_then(|()| {
            let named = sys::rename(&part, &to).and_then(|()| set_guest_name(&to, path));
            named.inspect_err(|_| {
                let _ = sys::unlink(&to);
                let _ = sys::unlink(&part);
            })
        })?;
        log(format_args!(
            "fs {}: the game's own copy of the mod's file {}",
            show(path),
            show(&from)
        ));
        Ok(to)
    }
}

/// `from` into the new file `to`, which goes again when that fails.
fn copy(from: &[u8], to: &[u8]) -> Sys {
    use std::os::fd::FromRawFd;
    // SAFETY: descriptors just opened, which nobody else has.
    let mut input = unsafe { std::fs::File::from_raw_fd(sys::open(from, libc::O_RDONLY)?) };
    let out = sys::open(to, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
    // SAFETY: as above.
    let mut out = unsafe { std::fs::File::from_raw_fd(out) };
    let copied = std::io::copy(&mut input, &mut out).and_then(|_| crate::save_sync::close(out));
    copied.map_err(|e| {
        let _ = sys::unlink(to);
        e.raw_os_error().unwrap_or(libc::EIO)
    })
}

/// Keeps the guest name of `path` with the entry `host`, when its physical name is another.
pub fn set_guest_name(host: &[u8], path: &[u8]) -> Sys {
    let path = fs_paths::forward(path, PATH_MAX);
    let guest = fs_paths::last_part(&path);
    if guest.len() >= NAME_MAX {
        return Err(libc::ENAMETOOLONG);
    }
    let physical = host.rsplit(|&b| b == b'/').next().unwrap_or(host);
    if physical != guest {
        return sys::set_attribute(host, GUEST_NAME, guest);
    }
    match sys::remove_attribute(host, GUEST_NAME) {
        Err(libc::ENODATA) => Ok(()),
        gone => gone,
    }
}
