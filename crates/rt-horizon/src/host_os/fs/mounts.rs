// SPDX-License-Identifier: GPL-3.0-only
// The rules and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! The mount table: guest names (`rom:`, `save:`, ...) and the folders, images and packages of the host behind them.

use super::image::{self, Image};
use super::names::Indexes;
use super::save::{self, TXNS};
use super::sys::{cut, mkdir, rm_tree, stat};
use super::{
    INVALID_MOUNT_NAME, MOUNT_NAME_EXISTS, OK, PATH_MAX, TARGET_NOT_FOUND, answer, die, lock,
    mount_name, show, text,
};
use crate::fs_paths;
use crate::host_os::account::dm_account_users;
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{c_char, c_int};
use std::sync::Mutex;

/// Monster Hunter Rise mounts every add-on content it owns right after the first-boot settings: 252 licences in the folder.
pub const MAX_MOUNT: usize = 512;
/// The longest mount name and its NUL.
pub const MOUNT_NAME: usize = 32;

#[derive(Default)]
pub struct Mount {
    /// Empty: an Unmount freed the entry.
    pub name: Vec<u8>,
    /// What the game reads and writes: a save's work folder, `commit` + `.work`.
    pub dir: Vec<u8>,
    /// The mods' folders, which are read first (`a:b`).
    pub overlay: Vec<u8>,
    /// The save's committed folder; empty for all other mounts.
    pub commit: Vec<u8>,
    /// `dir` is a RomFS image, a package or dumps.
    pub image: Option<Image>,
    /// How often a mount that is no save was mounted under this name.
    refs: u32,
    pub read_only: bool,
    /// A RAM disk: the folder goes with the mount.
    scratch: bool,
    /// The transaction, by the entry that began it: a second name for a save shares it.
    pub txn: Option<usize>,
    /// Mounted as save data, a transaction or its read-only fallback.
    pub save: bool,
    /// A save the game has mounted and not unmounted since.
    held: bool,
    /// Why a save of this run is read-only, an errno: told at every Commit.
    pub refused: c_int,
}

#[derive(Default)]
pub struct Table {
    pub mounts: Vec<Mount>,
    pub indexes: Indexes,
}

/// The path lock: every lookup, and what a lookup leads to (create, rename, list). A Commit lets it go before it syncs the storage.
pub static TABLE: Mutex<Option<Table>> = Mutex::new(None);
/// Held with the path lock by all that changes the table, and by a Commit and the cloud's copy of a save until they are done.
pub static CHANGES: Mutex<()> = Mutex::new(());

pub type Locked = std::sync::MutexGuard<'static, Option<Table>>;

/// The table under its lock.
pub fn table(locked: &mut Locked) -> &mut Table {
    locked.get_or_insert_default()
}

/// Whether a guest path or, with a ':' behind it, a mount name is on `m`.
pub fn matches(m: &Mount, path: &[u8]) -> bool {
    let n = fs_paths::mount_len(path);
    n != 0 && m.name == path[..n]
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mods {
    #[default]
    None,
    /// The game's own RomFS, under whatever name the game gives it ("rom", Trinity's "data", ...).
    RomFs,
    SdCard,
}

#[derive(Clone, Copy, Default)]
pub struct How {
    pub read_only: bool,
    /// Save data, as a transaction.
    pub save: bool,
    /// Files that cannot be opened answer "target not found" and do not stop the host: the game runs without that add-on content.
    pub soft: bool,
    /// Whose files are read first.
    pub mods: Mods,
    pub scratch: bool,
}

impl How {
    pub const READ_ONLY: Self = Self {
        read_only: true,
        save: false,
        soft: false,
        mods: Mods::None,
        scratch: false,
    };
}

/// The first free entry, or the one behind the last. An entry an Unmount freed is taken again, unless a mounted one still shares its transaction
/// or files of the save are open on it: a game that mounts and unmounts again and again does not fill the table.
fn free_entry(mounts: &[Mount]) -> usize {
    let free = |f: &usize| {
        let m = &mounts[*f];
        m.name.is_empty()
            && !mounts
                .iter()
                .any(|o| !o.name.is_empty() && o.txn == Some(*f))
            && !(m.txn == Some(*f) && save::open_files(*f) != 0)
    };
    (0..mounts.len()).find(free).unwrap_or(mounts.len())
}

/// The image a read-only mount of game files stands on, `None` for a folder, or what is wrong. A path that is neither is a stale or mistyped one:
/// stop there, not at the game's first failed read (Echoes of Wisdom crashed 0.3 s after nnMain, issue #615).
fn game_files(dir: &[u8]) -> Result<Option<Image>, &'static str> {
    if image::is_spec(dir) {
        return image::open(dir)
            .map(Some)
            .ok_or("cannot be used as a NUP package or as dumps (the log line above says why)");
    }
    match stat(dir) {
        Ok(entry) if entry.is_dir => Ok(None),
        Ok(entry) if entry.is_file => image::open(dir)
            .map(Some)
            .ok_or("are not a complete RomFS image"),
        _ => Err("are missing: neither a folder nor a RomFS image"),
    }
}

pub fn mount(name: &[u8], dir: &[u8], how: How) -> u32 {
    if name.is_empty() {
        return INVALID_MOUNT_NAME; // it would match an entry an Unmount freed
    }
    let mut locked = lock(&TABLE);
    let table = table(&mut locked);
    let changes = lock(&CHANGES);
    if let Some(m) = table.mounts.iter_mut().find(|m| m.name == name) {
        return mount_again(m, dir, how);
    }
    let at = free_entry(&table.mounts);
    if at == MAX_MOUNT {
        die(format_args!("mount table full"));
    }
    TXNS[at].clear();
    let again = at < table.mounts.len();
    if again {
        table.mounts[at] = Mount::default();
    }
    let env = env_store::fs();
    let mods = match how.mods {
        Mods::SdCard => env.sd_overlay,
        Mods::RomFs => env.romfs_overlay,
        Mods::None => env.romfs_overlay.filter(|_| name == b"rom"),
    };
    let mut m = Mount {
        name: cut(name, MOUNT_NAME).to_vec(),
        dir: cut(dir, PATH_MAX).to_vec(),
        overlay: mods.map_or(Vec::new(), |o| cut(o.to_bytes(), 4096).to_vec()),
        refs: u32::from(!how.save),
        read_only: how.read_only,
        scratch: how.scratch,
        save: how.save,
        held: how.save,
        ..Mount::default()
    };
    if how.save {
        begin_save(&mut m, at, &table.mounts, dir);
    } else if how.read_only {
        let files = game_files(dir);
        if let Err(bad) = files {
            if how.soft {
                log(format_args!(
                    "[RED] fs mount {}: the files {} {bad}: answered \"target not found\"",
                    show(name),
                    show(dir)
                ));
                return TARGET_NOT_FOUND;
            }
            let hint = if bad.contains("missing") {
                " (the rom mount is DM_ROMFS, or $DM_ROOT/romfs when DM_ROMFS is unset)"
            } else {
                ""
            };
            die(format_args!(
                "the game files {} ({}:) {bad}{hint}",
                show(dir),
                show(name)
            ));
        }
        m.image = files.unwrap_or(None);
        if m.image.as_ref().is_some_and(|i| i.slot().is_none()) {
            if how.soft {
                return TARGET_NOT_FOUND;
            }
            die(format_args!("image table full"));
        }
    }
    let refused = m.refused;
    let shown = if how.save {
        m.dir.clone()
    } else {
        cut(dir, PATH_MAX).to_vec()
    };
    let first = !m.overlay.is_empty();
    if again {
        table.mounts[at] = m;
    } else {
        table.mounts.push(m);
    }
    drop(changes);
    if refused != 0 {
        save::tell(-refused);
    }
    if !how.read_only && !how.save {
        let _ = mkdir(dir);
    }
    let kind = if how.read_only || refused != 0 {
        " (read-only)"
    } else if how.save {
        " (transactional save: work directory, swapped in atomically on Commit)"
    } else {
        ""
    };
    log(format_args!(
        "fs mount {}: → {}{kind}{}{}",
        show(name),
        show(&shown),
        if first { " (overlay first)" } else { "" },
        if again {
            " (an unmounted entry taken again)"
        } else {
            ""
        }
    ));
    OK
}

/// A mount of a name that is there.
fn mount_again(m: &mut Mount, dir: &[u8], how: How) -> u32 {
    if how.scratch {
        return MOUNT_NAME_EXISTS;
    }
    if !m.save {
        // One Unmount then leaves it mounted.
        if !how.save && m.dir == dir {
            m.refs += 1;
            return OK;
        }
        log(format_args!(
            "[RED] fs mount {}: already mounted at {}, not {} (returning 0x7802)",
            show(&m.name),
            show(&m.dir),
            show(dir)
        ));
        return MOUNT_NAME_EXISTS;
    }
    if how.save {
        // On Horizon a second mount of a name fails until the Unmount. DOOM Eternal's save jobs rely on it: each mounts "savedir", retries every
        // 100 ms while that fails, and serializes into one buffer they share. Answered with success, an autosave and a profile save ran at once
        // and one file was written with the other's bytes.
        if m.held {
            return MOUNT_NAME_EXISTS;
        }
        // One user: Unmount leaves the entry. The name keeps the save it has, which the game then reads as the other user's.
        if !m.commit.is_empty() && m.commit != dir {
            log(format_args!(
                "[RED] fs mount {}: the name still holds the save {}, not {} (no Unmount before it)",
                show(&m.name),
                show(&m.commit),
                show(dir)
            ));
        }
        m.held = true;
    }
    OK
}

/// The transaction of a save. A second name for a save that is mounted (account and device save data are one save of the host) shares its
/// transaction, whose pending writes a new copy would drop; an unmounted entry's is not taken up again.
fn begin_save(m: &mut Mount, at: usize, mounts: &[Mount], dir: &[u8]) {
    let same = |o: &&Mount| !o.name.is_empty() && o.commit == dir;
    if let Some(other) = mounts.iter().find(same) {
        m.commit = other.commit.clone();
        m.dir = other.dir.clone();
        m.txn = other.txn;
        return;
    }
    match save::begin(dir) {
        Ok(work) => {
            m.commit = std::mem::replace(&mut m.dir, cut(&work, PATH_MAX).to_vec());
            m.txn = Some(at);
            TXNS[at].start(&m.name);
        }
        Err(errno) => {
            m.read_only = true;
            m.refused = errno;
        }
    }
}

/// Whether `name` is a save's, asked before the path lock is taken (issue #299).
pub fn is_save(name: &[u8]) -> bool {
    let mut locked = lock(&TABLE);
    let mounts = &table(&mut locked).mounts;
    !name.is_empty() && mounts.iter().any(|m| m.save && m.name == name)
}

/// The folder a mount stands on: while the mount is there nothing may delete or move it, or what the game writes next is lost (found by
/// Shape6253).
pub fn is_root(mounts: &[Mount], host: &[u8]) -> bool {
    mounts.iter().any(|m| !m.name.is_empty() && m.dir == host)
}

/// `bool` in w0. The SDK asks its own mount table, which stays empty. Engage (IL2CPP) asks whether "rom:" is mounted before it opens a file.
pub unsafe extern "C" fn is_mounted(name: *const c_char) -> c_int {
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    let mut locked = lock(&TABLE);
    let mounts = &table(&mut locked).mounts;
    c_int::from(!name.is_empty() && mounts.iter().any(|m| m.name == name))
}

pub fn path_mounted(path: &[u8]) -> bool {
    let mounted = {
        let mut locked = lock(&TABLE);
        table(&mut locked).mounts.iter().any(|m| matches(m, path))
    };
    if !mounted && super::verbose() {
        log(format_args!("fs path not mounted: {}", show(path)));
    }
    mounted
}

/// The SDK's C library checks every path with it before it calls nn::fs (sdk+0x8ef50, under open / stat / opendir). Ace Attorney Investigations
/// Collection (Unity 2022): File.Exists failed with no nn::fs call at all, and the game crashed on a null asset (main+0x31100ec; found by armyja,
/// issue #18).
pub unsafe extern "C" fn is_path_mounted(path: *const c_char) -> c_int {
    // SAFETY: null or the game's string.
    c_int::from(path_mounted(unsafe { text(path) }))
}

/// Frees a mount at its last name: files of an image that are still open stay readable. A save's entry stays for one user, and only its name can
/// be mounted again; with more users the name goes, and what was not committed with it.
pub unsafe extern "C" fn unmount(name: *const c_char) {
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    if name.is_empty() {
        return;
    }
    if is_save(name) {
        super::dm_thread_save_request();
    }
    let mut locked = lock(&TABLE);
    let table = table(&mut locked);
    let changes = lock(&CHANGES);
    let several = dm_account_users() >= 2;
    let (mut image, mut scratch) = (None, None);
    for m in table.mounts.iter_mut().filter(|m| m.name == name) {
        if m.save {
            m.held = false;
            if !several {
                continue;
            }
            let save = if m.commit.is_empty() {
                &m.dir
            } else {
                &m.commit
            };
            log(format_args!(
                "fs unmount {} (save {})",
                show(name),
                show(save)
            ));
            if let Some(txn) = m.txn {
                TXNS[txn].unnamed(name);
            }
            m.name.clear();
        } else {
            m.refs = m.refs.saturating_sub(1);
            if m.refs > 0 {
                continue;
            }
            log(format_args!("fs unmount {} ({})", show(name), show(&m.dir)));
            m.name.clear();
            m.overlay.clear();
            image = m.image.take();
            if m.scratch {
                scratch = Some(m.dir.clone());
            }
        }
    }
    drop(changes);
    drop(image);
    if let Some(dir) = scratch
        && let Err(e) = rm_tree(&dir)
    {
        answer("remove scratch disk", &dir, e);
    }
}

impl Table {
    /// The transaction whose work folder has the host's path in it, the deepest.
    pub fn transaction_of(&self, host: &[u8]) -> Option<usize> {
        let begun = self.mounts.iter().enumerate();
        let begun = begun.filter(|(i, m)| m.txn == Some(*i));
        let inside = begun.filter(|(_, m)| {
            let rest = host.strip_prefix(&m.dir[..]);
            rest.is_some_and(|r| r.is_empty() || r.starts_with(b"/"))
        });
        inside.max_by_key(|(_, m)| m.dir.len()).map(|(i, _)| i)
    }
}
