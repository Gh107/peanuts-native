// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! Folders: a game opens one, reads its entries and closes it. The entries of an image, and of a mount with the mods' folders, are a list made at the
//! open; any other folder is read from the storage as the game reads it.

use super::image::on_image;
use super::mounts::{Mount, TABLE, matches, table};
use super::names::{For, Indexes, NAME_MAX, guest_name, roots};
use super::sys::{Dir, cut, stat};
use super::{
    FAIL, FILE, OK, PATH_MAX, answer, dm_thread_save_request, dm_thread_service_request, lock, text,
};
use crate::fs_paths::{self, forward};
use crate::mods;
use std::collections::HashSet;
use std::ffi::{CString, c_char, c_int};

/// `DirectoryEntry` of the SDK.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DirectoryEntry {
    name: [u8; NAME_MAX],
    pad: [u8; 3],
    kind: i8,
    pad2: [u8; 3],
    size: i64,
}
const _: () = assert!(size_of::<DirectoryEntry>() == 0x310);

impl DirectoryEntry {
    fn new(name: &[u8], is_file: bool, size: u64) -> Self {
        let mut entry = Self {
            name: [0; NAME_MAX],
            pad: [0; 3],
            kind: is_file.into(),
            pad2: [0; 3],
            size: if is_file { size as i64 } else { 0 },
        };
        let name = cut(name, NAME_MAX);
        entry.name[..name.len()].copy_from_slice(name);
        entry
    }
}

enum Source {
    /// A list and the place in it.
    List(Vec<DirectoryEntry>, usize),
    Folder(Dir, Vec<u8>),
}

pub struct Handle {
    source: Source,
    /// 1: folders, 2: files.
    mode: c_int,
}

impl Handle {
    fn wants(&self, is_file: bool) -> bool {
        self.mode & (1 << i32::from(is_file)) != 0
    }

    fn give(source: Source, mode: c_int, to: &mut *mut Self) -> u32 {
        *to = Box::into_raw(Box::new(Self { source, mode }));
        OK
    }
}

/// What a folder of a mount with mods holds: the entries of all their folders, the last one's first, then the image's own, each name once, with
/// what the game would open under it.
fn listed(m: &Mount, indexes: &mut Indexes, rest: &[u8]) -> Vec<DirectoryEntry> {
    let rest = forward(rest, PATH_MAX);
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |name: Vec<u8>| {
        if seen.insert(name.clone()) {
            names.push(name);
        }
    };
    let folders = [&m.dir[..]].into_iter().chain(roots(&m.overlay)).take(65);
    let folders: Vec<_> = folders.enumerate().collect();
    for (i, root) in folders.into_iter().rev() {
        let Ok(folder) = indexes.under(root, &rest, i != 0 || m.read_only) else {
            continue;
        };
        for (entry, _) in Dir::open(&folder).into_iter().flatten() {
            if let Ok(name) = guest_name(&folder, entry.to_bytes()) {
                add(name);
            }
        }
    }
    let image = m.image.as_ref().map(|i| i.view());
    if let Some(image) = image
        && let Ok(folder) = image.find(&rest).map(|k| image.entry(k))
        && !folder.is_file
    {
        for k in folder.at..folder.at + folder.size {
            add(cut(image.entry(k).name, NAME_MAX).to_vec());
        }
    }
    let of = |name: Vec<u8>| {
        let path = [&rest, &b"/"[..], &name].concat();
        let path = cut(&path, 2048);
        let (is_file, size) = match indexes.overlay(m, path) {
            Ok(host) => stat(&host).map_or((false, 0), |e| (!e.is_dir, e.size as u64)),
            Err(_) => {
                let entry = image.and_then(|i| i.find(path).ok().map(|k| i.entry(k)));
                entry.map_or((false, 0), |e| (e.is_file, e.size))
            }
        };
        DirectoryEntry::new(&name, is_file, size)
    };
    names.into_iter().map(of).collect()
}

pub unsafe extern "C" fn open(out: *mut *mut Handle, path: *const c_char, mode: c_int) -> u32 {
    dm_thread_service_request();
    // SAFETY: the game's path, and its room for a handle.
    let (path, out) = unsafe { (text(path), &mut *out) };
    match on_image(path) {
        Some(Err(e)) => return answer("opendir", path, e),
        Some(Ok((reader, k))) => {
            let image = reader.view();
            let folder = image.entry(k);
            if folder.is_file {
                return answer("opendir", path, libc::ENOTDIR);
            }
            let entries = (folder.at..folder.at + folder.size).map(|k| {
                let e = image.entry(k);
                DirectoryEntry::new(e.name, e.is_file, e.size)
            });
            return Handle::give(Source::List(entries.collect(), 0), mode, out);
        }
        None => {}
    }
    let mount = fs_paths::mount_len(path);
    if super::mounts::is_save(&path[..mount]) {
        dm_thread_save_request();
    }
    let mut locked = lock(&TABLE);
    let table = table(&mut locked);
    let host = match table.find(path, For::Reading) {
        Ok(found) => found.path,
        Err((e, _)) => return answer("path", path, e),
    };
    let dir = match Dir::open(&host) {
        Ok(dir) => dir,
        Err(e) => return answer("opendir", &host, e),
    };
    let mods = |m: &&Mount| !m.overlay.is_empty() && matches(m, path);
    let source = match table.mounts.iter().find(mods) {
        Some(m) => Source::List(listed(m, &mut table.indexes, &path[mount + 1..]), 0),
        None => Source::Folder(dir, host),
    };
    Handle::give(source, mode, out)
}

pub unsafe extern "C" fn read(
    count: *mut i64,
    out: *mut DirectoryEntry,
    handle: *mut Handle,
    most: i64,
) -> u32 {
    dm_thread_service_request();
    // SAFETY: the game's room for the count, and null or a handle of this file's.
    let (count, handle) = unsafe { (&mut *count, handle.as_mut()) };
    *count = 0;
    let Some(handle) = handle else {
        return FAIL;
    };
    let _paths = lock(&TABLE);
    let mode = handle.mode;
    let wants = |is_file: bool| mode & (1 << i32::from(is_file)) != 0;
    let mut put = |entry| {
        // SAFETY: the game's room for `most` entries.
        unsafe { out.add(*count as usize).write(entry) };
        *count += 1;
        *count < most
    };
    if most <= 0 {
        return OK;
    }
    match &mut handle.source {
        Source::List(entries, at) => {
            for entry in entries.iter().skip(*at) {
                *at += 1;
                if wants(entry.kind == FILE) && !put(*entry) {
                    break;
                }
            }
        }
        Source::Folder(dir, path) => {
            while let Some((name, is_dir)) = dir.next() {
                // A mod library's own file
                if mods::save_hidden(&name) {
                    continue;
                }
                // The folder says what is a folder; a file's size needs a look, through links.
                let (is_file, size) = if is_dir {
                    (false, 0)
                } else if let Ok(entry) = dir.stat(&name) {
                    (!entry.is_dir, entry.size as u64)
                } else {
                    continue;
                };
                if !wants(is_file) {
                    continue;
                }
                match guest_name(path, name.to_bytes()) {
                    Ok(name) => {
                        if !put(DirectoryEntry::new(&name, is_file, size)) {
                            break;
                        }
                    }
                    Err(e) => {
                        let entry = [&path[..], b"/", name.to_bytes()].concat();
                        return answer("directory name", &entry, e);
                    }
                }
            }
        }
    }
    OK
}

/// The game also closes after a failed open.
pub unsafe extern "C" fn close(handle: *mut Handle) {
    dm_thread_service_request();
    if !handle.is_null() {
        // SAFETY: the box the open gave, closed once.
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// The place a read has come to stays.
pub unsafe extern "C" fn count(out: *mut i64, handle: *const Handle) -> u32 {
    dm_thread_service_request();
    let _paths = lock(&TABLE);
    // SAFETY: the game's room for the count, and an open handle.
    let (out, handle) = unsafe { (&mut *out, &*handle) };
    let n = match &handle.source {
        Source::List(entries, _) => entries
            .iter()
            .filter(|e| handle.wants(e.kind == FILE))
            .count(),
        Source::Folder(_, path) => {
            let dir = match Dir::open(path) {
                Ok(dir) => dir,
                Err(e) => return answer("opendir", path, e),
            };
            let counts = |(name, _): &(CString, bool)| {
                let entry = [&path[..], b"/", name.to_bytes()].concat();
                !mods::save_hidden(name) && stat(&entry).is_ok_and(|e| handle.wants(!e.is_dir))
            };
            dir.filter(counts).count()
        }
    };
    *out = n as i64;
    OK
}
