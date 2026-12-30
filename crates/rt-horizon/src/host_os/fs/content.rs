// SPDX-License-Identifier: GPL-3.0-only
// The mounts and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! What a game mounts beside its save: the RomFS, add-on content, system data, the SD card, temporary and cache storage, RAM disks.

use super::image;
use super::mounts::{How, MOUNT_NAME, Mods, TABLE, is_root, mount, table};
use super::names::{guest_name, roots};
use super::sys::{Dir, c, cut, empty_dir, exists, lstat, mkdir, rm_tree, rmdir, stat};
use super::{
    FAIL, OK, PATH_MAX, TARGET_NOT_FOUND, answer, dm_thread_service_request, lock, mii_model,
    mount_name, show,
};
use crate::fs_paths::{PnRomfsTables, pn_hz_fs_romfs_add, pn_hz_fs_romfs_work_size};
use crate::nup_image;
use rt_config::env_store::{self, FsEnv};
use rt_config::log::{Hex, log};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Once, OnceLock};

/// What the start says, or a folder in the game's own.
fn or_own(set: Option<&'static CStr>, env: &FsEnv, own: &str) -> Vec<u8> {
    if let Some(set) = set {
        return set.to_bytes().to_vec();
    }
    let (root, more) = match env.root {
        Some(root) => (root, ""),
        None => (env.home.unwrap_or(c"(null)"), "/dm-work"),
    };
    let path = [root.to_bytes(), more.as_bytes(), b"/", own.as_bytes()].concat();
    cut(&path, PATH_MAX).to_vec()
}

/// The game's temporary storage, with `end` behind it.
fn temporary(end: &str) -> Vec<u8> {
    let env = env_store::fs();
    let mut path = or_own(env.temp, &env, "run/platform/temp");
    path.extend_from_slice(end.as_bytes());
    path
}

/// The rom reads the host's files directly.
const NO_CACHE: usize = 0x1000;

pub unsafe extern "C" fn rom_cache_size(out: *mut usize) -> u32 {
    // SAFETY: the game's room for a size.
    unsafe { out.write(NO_CACHE) };
    OK
}

pub unsafe extern "C" fn rom_cache_size_of(out: *mut usize, _program: c_int) -> u32 {
    // SAFETY: the game's room for a size.
    unsafe { rom_cache_size(out) }
}

const ROM: How = How {
    mods: Mods::RomFs,
    ..How::READ_ONLY
};

/// `DM_NSP_ROMFS=<base dump>[|<update dump>]`, a diagnostic, mounts the rom from the dumps in place of what `DM_ROMFS` names: the one way to run a
/// game from its dumps. A value too long for a dump spec is refused, not cut: a cut path could name another file.
pub unsafe extern "C" fn mount_rom(name: *const c_char, _cache: *mut c_void, _size: usize) -> u32 {
    dm_thread_service_request();
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    let env = env_store::fs();
    let Some(dumps) = env.nsp_romfs.filter(|d| !d.is_empty()) else {
        return mount(name, &or_own(env.romfs, &env, "romfs"), ROM);
    };
    let spec = [b"nsp:", dumps.to_bytes()].concat();
    if spec.len() >= 1100 {
        log(format_args!(
            "[RED] fs mount {}: DM_NSP_ROMFS is {} characters, more than the {} a dump spec holds: nothing is mounted",
            show(name),
            spec.len() - 4,
            1100 - 5
        ));
        return TARGET_NOT_FOUND;
    }
    mount(name, &spec, ROM)
}

pub unsafe extern "C" fn mount_rom_plain(name: *const c_char) -> u32 {
    // SAFETY: the game's string.
    unsafe { mount_rom(name, std::ptr::null_mut(), 0) }
}

/// SDK 19's overload with a program index (Metroid Prime 4: Beyond; a Switch 2 Edition's program 1, which reads program 0's RomFS too: Super Mario
/// Bros. Wonder). Index n mounts `DM_ROMFS_PROGRAM_<n>`. Without one, index 0 is `DM_ROMFS`, and another fails as a missing target rather than
/// mounting this program's files under the other's name (PR #1639 upstream).
pub unsafe extern "C" fn mount_rom_of(
    name: *const c_char,
    program: c_int,
    cache: *mut c_void,
    size: usize,
) -> u32 {
    if let Some(dir) = env_store::program_romfs(program).filter(|d| !d.is_empty()) {
        dm_thread_service_request();
        // SAFETY: null or the game's string.
        return mount(unsafe { mount_name(name) }, dir.to_bytes(), How::READ_ONLY);
    }
    if program == 0 {
        // SAFETY: the game's.
        return unsafe { mount_rom(name, cache, size) };
    }
    log(format_args!(
        "[RED] fs::MountRom({}, program index {program}): DM_ROMFS_PROGRAM_{program} is unset",
        // SAFETY: null or the game's string.
        crate::host_os::Text(name)
    ));
    TARGET_NOT_FOUND
}

// ---------- Add-on content ----------

fn count_folder(dir: &[u8], tables: &mut PnRomfsTables, depth: usize) {
    for (entry, is_dir) in Dir::open(dir).into_iter().flatten() {
        let Ok(name) = guest_name(dir, entry.to_bytes()) else {
            continue;
        };
        pn_hz_fs_romfs_add(tables, !is_dir, name.len());
        let path = [dir, b"/", entry.to_bytes()].concat();
        if is_dir && depth < 64 && path.len() < 1280 {
            count_folder(&path, tables, depth + 1);
        }
    }
}

/// Whether what add-on content or system data names is an image to open, not a folder.
fn is_image(dir: &[u8]) -> bool {
    image::is_spec(dir) || stat(dir).is_ok_and(|e| e.is_file)
}

/// The cache a game asks for: on Horizon the RomFS's file table. The host needs none, but games take it from heaps sized for the real answer: Mario
/// Kart 8 Deluxe mounts its add-on content with a cache from its 0x3130-byte AocHeap, and with a 4 KB answer the decryption buffer
/// that follows came back null (main+0x87376c).
fn work_size(dir: &[u8]) -> usize {
    let mut tables = PnRomfsTables::default();
    if is_image(dir) {
        let Some(image) = image::open(dir) else {
            return NO_CACHE;
        };
        let view = image.view();
        for entry in (1..view.count()).map(|k| view.entry(k)) {
            pn_hz_fs_romfs_add(&mut tables, entry.is_file, entry.name.len());
        }
    } else {
        count_folder(dir, &mut tables, 0);
    }
    pn_hz_fs_romfs_work_size(&tables)
}

/// Add-on content `index` of `DM_AOC_DIR`: `<index>.nup`, `<index>.nsp` (a plaintext NSP, or the add-on's own dump), `<index>.img` or the folder
/// `<index>`, made from the player's own by the packing script or the launcher. An entry can also be a link to a descriptor the launcher opened
/// (`fd:<n>/<name>`), or to a whole dump spec.
fn add_on(index: c_int) -> Option<Vec<u8>> {
    let base = env_store::add_on_dir()
        .filter(|b| !b.is_empty())?
        .to_bytes();
    let of = |end: &str| [base, format!("/{index}{end}").as_bytes()].concat();
    let fits = |path: Vec<u8>| Some(path).filter(|p| p.len() < PATH_MAX);
    for kind in [".nup", ".nsp"] {
        let Some(path) = fits(of(kind)) else {
            break;
        };
        let content = format!(":aoc/{index}");
        if stat(&path).is_ok_and(|e| e.is_file) {
            return fits([&path, content.as_bytes()].concat());
        }
        let Ok(link) = std::fs::read_link(super::sys::as_path(&path)) else {
            continue;
        };
        let link = std::os::unix::ffi::OsStringExt::into_vec(link.into_os_string());
        if link.is_empty() || link.len() >= 1404 {
            continue;
        }
        let dump = kind == ".nsp";
        let pick = format!("|aoc/{index}|pick/");
        if dump
            && link.starts_with(b"nsp:")
            && link.windows(pick.len()).any(|w| w == pick.as_bytes())
        {
            return fits(link);
        }
        let mut descriptor = 0;
        // SAFETY: a C string and room for the number.
        if unsafe { nup_image::nup_fd_spec(c(&link).as_ptr(), &mut descriptor) } > 0 {
            let spec = fits([&link, content.as_bytes()].concat())?;
            // An XCI needs the dumps' reader.
            if dump && !nup_image::is_spec(&spec) {
                return fits([b"nsp:", &link[..], format!("|aoc/{index}").as_bytes()].concat());
            }
            return Some(spec);
        }
    }
    let there = |end, is_file: bool| {
        fits(of(end)).filter(|p| stat(p).is_ok_and(|e| if is_file { e.is_file } else { e.is_dir }))
    };
    there(".img", true).or_else(|| there("", false))
}

/// Whether add-on content can be mounted: it is there and, when it is no folder, opens as an image. Only these are reported as owned (`misc/add_on.rs`):
/// a DLC that cannot be read is one red line and the game runs without it; a launcher's link to a .nup without that add-on stopped the game
/// at its mount (Forgejo #30). The mods ask too (`dm_mod.h` aoc_usable).
#[unsafe(no_mangle)]
pub extern "C" fn dm_aoc_usable(index: c_int) -> c_int {
    let Some(dir) = add_on(index) else {
        log(format_args!(
            "[RED] aoc: add-on content {index} in DM_AOC_DIR={} is neither a folder, a RomFS image nor a .nup that is there: the game runs without it",
            env_store::add_on_dir()
                .unwrap_or(c"unset")
                .to_string_lossy()
        ));
        return 0;
    };
    if is_image(&dir) {
        if image::open(&dir).is_none() {
            log(format_args!(
                "[RED] aoc: add-on content {index} ({}) cannot be read (the line above says why): the game runs without it",
                show(&dir)
            ));
            return 0;
        }
    } else if !exists(&dir) {
        // A link to a descriptor no reader takes
        log(format_args!(
            "[RED] aoc: add-on content {index} ({}) is neither a package, a dump nor a folder that is there: the game runs without it",
            show(&dir)
        ));
        return 0;
    }
    1
}

pub unsafe extern "C" fn add_on_cache_size(out: *mut usize, index: c_int) -> u32 {
    // An index the host does not have: the mount fails then.
    let size = add_on(index).map_or(NO_CACHE, |dir| work_size(&dir));
    // SAFETY: the game's room for a size.
    unsafe { out.write(size) };
    OK
}

pub unsafe extern "C" fn mount_add_on(
    name: *const c_char,
    index: c_int,
    _cache: *mut c_void,
    _size: usize,
) -> u32 {
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    let Some(dir) = add_on(index) else {
        log(format_args!(
            "fs mount add-on content {}: index {index} does not exist (DM_AOC_DIR={})",
            show(name),
            env_store::add_on_dir()
                .unwrap_or(c"unset")
                .to_string_lossy()
        ));
        return TARGET_NOT_FOUND;
    };
    let how = How {
        soft: true,
        ..How::READ_ONLY
    };
    let r = mount(name, &dir, how);
    // A mod's files for this add-on are read first (#633). The cache size leaves out what a mod adds: the host never uses the cache, and a size too
    // large is what broke Mario Kart 8 Deluxe's heap.
    if r == OK
        && let Some(mods) = env_store::add_on_overlay(index).filter(|o| !o.is_empty())
    {
        let mut locked = lock(&TABLE);
        let mounts = &mut table(&mut locked).mounts;
        if let Some(m) = mounts.iter_mut().find(|m| m.name == name) {
            m.overlay = cut(mods.to_bytes(), 4096).to_vec();
        }
        drop(locked);
        log(format_args!(
            "fs mount {}: add-on content {index} reads {} first",
            show(name),
            mods.to_string_lossy()
        ));
    }
    r
}

// ---------- System data ----------

/// MiiModel. Mario Kart 8 Deluxe mounts it as MiiResource: and builds Mii heads from it at boot.
const MII_MODEL: u64 = 0x0100_0000_0000_0802;

/// `DM_MII_MODEL`: the player's own, when it has the six files the SDK reads whole.
fn own_mii_model() -> Option<Vec<u8>> {
    let dir = env_store::fs().mii_model.filter(|d| !d.is_empty())?;
    let dir = dir.to_bytes();
    let files = [
        "NXTextureLowLinear.dat",
        "NXTextureLowSRGB.dat",
        "NXTextureMidLinear.dat",
        "NXTextureMidSRGB.dat",
        "ShapeMid.dat",
        "ShapeHigh.dat",
    ];
    let there = |file: &&str| {
        let path = [dir, b"/", file.as_bytes()].concat();
        stat(&path).is_ok_and(|e| e.is_file && e.size != 0)
    };
    if dir.len() >= PATH_MAX || !files.iter().all(there) {
        return None;
    }
    static SAID: Once = Once::new();
    SAID.call_once(|| {
        log(format_args!(
            "mii: MiiModel system data from the firmware in {} (DM_MII_MODEL)",
            show(dir)
        ));
    });
    Some(dir.to_vec())
}

/// System data archives are the firmware's, which the host does not have. MiiModel is the player's own, or a stand-in with every part empty; any
/// other answers "target not found", as for a title that is not installed.
fn system_data(id: u64) -> Option<Vec<u8>> {
    if id != MII_MODEL {
        return None;
    }
    if let Some(own) = own_mii_model() {
        return Some(own);
    }
    let dir = temporary(&format!("_sysdata/{id:016x}"));
    (dir.len() < PATH_MAX && mii_model::stand_in(super::sys::as_path(&dir))).then_some(dir)
}

pub unsafe extern "C" fn system_data_cache_size(out: *mut usize, id: u64) -> u32 {
    let size = system_data(id).map_or(NO_CACHE, |dir| work_size(&dir));
    // SAFETY: the game's room for a size.
    unsafe { out.write(size) };
    OK
}

pub unsafe extern "C" fn mount_system_data(
    name: *const c_char,
    id: u64,
    _cache: *mut c_void,
    _size: usize,
) -> u32 {
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    let Some(dir) = system_data(id) else {
        log(format_args!(
            "[RED] fs mount system data {}: the host has no {id:016x}",
            show(name)
        ));
        return TARGET_NOT_FOUND;
    };
    mount(name, &dir, How::READ_ONLY)
}

// ---------- The SD card ----------

fn mirror(from: &[u8], to: &[u8]) {
    for (entry, _) in Dir::open(from).into_iter().flatten() {
        let of = |dir: &[u8]| [dir, b"/", entry.to_bytes()].concat();
        let (from, to) = (of(from), of(to));
        if from.len() < 1024 && to.len() < 1024 && stat(&from).is_ok_and(|e| e.is_dir) {
            let _ = mkdir(&to);
            mirror(&from, &to);
        }
    }
}

/// Mods with code use the card: Cobalt (Fire Emblem Engage) reads its mods from sd:/engage/mods and writes sd:/engage/config, Skyline keeps its log
/// there. `DM_SDCARD` is the game's own folder and takes the writes; the mods' files are read first (`DM_SDCARD_OVERLAY`). Their folders are made in
/// the game's own too: a path the game creates is looked up there, and its parent may be a mod's.
pub unsafe extern "C" fn mount_sd_card(name: *const c_char) -> u32 {
    dm_thread_service_request();
    let env = env_store::fs();
    let dir = or_own(env.sd_card, &env, "run/platform/sdcard");
    let _ = mkdir(&dir);
    for root in roots(env.sd_overlay.unwrap_or_default().to_bytes()) {
        mirror(root, &dir);
    }
    let how = How {
        mods: Mods::SdCard,
        ..How::default()
    };
    // SAFETY: null or the game's string.
    mount(unsafe { mount_name(name) }, &dir, how)
}

// ---------- Temporary storage, RAM disks, cache storage ----------

pub unsafe extern "C" fn mount_temporary(name: *const c_char) -> u32 {
    // SAFETY: null or the game's string.
    mount(unsafe { mount_name(name) }, &temporary(""), How::default())
}

/// Each RAM disk is a new folder in `<temporary storage>_ramdisk`, beside the temporary storage, whose own mount would list it. The mount is in
/// this table and not the SDK's, which kept the name after our Unmount (Paper Mario: The Thousand-Year Door). A RAM disk does not outlive the
/// process: the first mount of a run removes what a killed one left.
pub unsafe extern "C" fn mount_ram_disk(
    name: *const c_char,
    _buffer: *mut c_void,
    _size: usize,
) -> u32 {
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    if name.is_empty() || name.len() >= MOUNT_NAME {
        return FAIL;
    }
    let root = temporary("_ramdisk");
    static STALE: Once = Once::new();
    STALE.call_once(|| {
        if root.len() < 1100
            && lstat(&root).is_ok()
            && let Err(e) = rm_tree(&root)
        {
            answer("remove stale scratch disks", &root, e);
        }
    });
    if root.len() >= 1100 {
        return FAIL;
    }
    if let Err(e) = mkdir(&root)
        && e != libc::EEXIST
    {
        return answer("mkdir scratch root", &root, e);
    }
    let path = [&root[..], b"/ramdisk.XXXXXX"].concat();
    if path.len() >= PATH_MAX {
        return FAIL;
    }
    let mut path = c(&path).into_bytes_with_nul();
    // SAFETY: a C string it may write to.
    if unsafe { libc::mkdtemp(path.as_mut_ptr().cast()) }.is_null() {
        let e = super::sys::errno();
        path.pop();
        return answer("mkdir scratch disk", &path, e);
    }
    path.pop();
    let how = How {
        scratch: true,
        ..How::default()
    };
    let r = mount(name, &path, how);
    if r != OK {
        let _ = rmdir(&path);
    }
    r
}

/// Cache storage `index` is the folder `<temporary storage>_cache<index>`, made when it is created or mounted. The list reports none, as on a new
/// console, so the game creates its storage at every boot (Tears of the Kingdom; the SDK's own list call aborted in sm::Initialize).
fn cache_dir(index: c_int) -> Vec<u8> {
    cut(&temporary(&format!("_cache{index}")), 1100).to_vec()
}

pub unsafe extern "C" fn cache_list(
    count: *mut c_int,
    _info: *mut c_void,
    _list: u64,
    _most: c_int,
) -> u32 {
    // SAFETY: the game's room for the count.
    unsafe { count.write(0) };
    OK
}

pub extern "C" fn create_cache(index: c_int, size: i64, journal: i64) -> u32 {
    let dir = cache_dir(index);
    log(format_args!(
        "fs create cache storage {index} ({size} bytes, journal {journal}) → {}",
        show(&dir)
    ));
    let _ = mkdir(&dir);
    OK
}

pub unsafe extern "C" fn mount_cache(name: *const c_char, index: c_int) -> u32 {
    let dir = cache_dir(index);
    let _ = mkdir(&dir);
    // SAFETY: null or the game's string.
    mount(unsafe { mount_name(name) }, &dir, How::default())
}

/// SDK 11's form with one argument (Monster Hunter Rise).
pub unsafe extern "C" fn mount_cache_0(name: *const c_char) -> u32 {
    // SAFETY: the game's string.
    unsafe { mount_cache(name, 0) }
}

pub extern "C" fn delete_cache(index: c_int) -> u32 {
    let mut locked = lock(&TABLE);
    let dir = cache_dir(index);
    if !is_root(&table(&mut locked).mounts, &dir) {
        let _ = rm_tree(&dir);
    } else if let Err(e) = empty_dir(&dir) {
        log(format_args!(
            "[RED] fs: the root {} of a mount could not be emptied errno={e}: what is left in it stays",
            show(&dir)
        ));
    }
    OK
}

/// The host's folders have no size of their own: 256 MB of data and of journal, more than a game asks for (Monster Hunter Rise; Octopath Traveler 0
/// asks for the largest before its first save, about 13 minutes in, and the SDK's own read an object the host never made).
pub unsafe extern "C" fn sizes(size: *mut i64, journal: *mut i64) -> u32 {
    for to in [size, journal] {
        if !to.is_null() {
            // SAFETY: the game's room for a size.
            unsafe { to.write(256 << 20) };
        }
    }
    OK
}

pub unsafe extern "C" fn free_space(size: *mut i64, _path: *const c_char) -> u32 {
    // SAFETY: as above.
    unsafe { sizes(size, std::ptr::null_mut()) }
}

pub extern "C" fn extend(_user: *const c_void, size: i64, journal: i64) -> u32 {
    log(format_args!(
        "fs extend save data to {size} bytes (journal {journal}): nothing to do"
    ));
    OK
}

pub extern "C" fn extend_device(size: i64, journal: i64) -> u32 {
    extend(std::ptr::null(), size, journal)
}

/// The highest cache storage index and the most data and journal one may take: CacheStorageIndexMax (+0x3188) and CacheStorageDataAndJournalSizeMax
/// (+0x3180) of the game's control data, which a .nup carries. Without it 0 and 0, a game that declared no cache storage. The SDK's own reached a
/// service the host never made (Professor Layton and the New World of Steam: a null read at sdk+0x3bd07c, called at main+0x20e99c).
pub unsafe extern "C" fn cache_limits(index: *mut c_int, size: *mut i64) -> u32 {
    static LIMITS: OnceLock<(c_int, i64)> = OnceLock::new();
    let limits = *LIMITS.get_or_init(|| {
        let romfs = env_store::fs().romfs.map(CStr::to_bytes);
        let package = romfs.filter(|r| nup_image::is_spec(r));
        let control = package.and_then(|r| nup_image::meta_record(r, 2));
        let of = |c: &Vec<u8>| {
            let size = c.get(0x3180..)?.first_chunk()?;
            let index = c.get(0x3188..)?.first_chunk()?;
            Some((u16::from_le_bytes(*index).into(), i64::from_le_bytes(*size)))
        };
        let known = control.as_ref().and_then(of);
        let (index, size) = known.unwrap_or_default();
        log(format_args!(
            "fs GetCacheStorageMax: index max {index}, data and journal max {} ({})",
            Hex(size as u64),
            if known.is_some() {
                "the game's control data"
            } else {
                "no control data: none"
            }
        ));
        (index, size)
    });
    // SAFETY: null or the game's room for the answers.
    unsafe {
        if !index.is_null() {
            index.write(limits.0);
        }
        if !size.is_null() {
            size.write(limits.1);
        }
    }
    OK
}
