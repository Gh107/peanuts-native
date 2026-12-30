// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! nn::fs. On a console it is a client of the fsp-srv service; here a mount name leads to a folder of the host, a RomFS image, a package or the
//! player's own dumps ([`mounts`]). [`names`] has the way from a guest path to the host's, [`image`] the images, [`save`] the save data and its
//! Commits, [`files`] and [`dirs`] what a game does with an entry, [`content`] the other mounts, [`labels`] the letters on the buttons.
//!
//! Two locks: the path lock is held by every lookup and by what it leads to; the second one with it by all that changes the mounts, and alone by a
//! Commit while it syncs the storage. Reads take neither.

mod content;
mod dirs;
mod files;
#[cfg(not(target_os = "android"))]
mod for_tests;
mod image;
mod labels;
mod log_reads;
mod mii_model;
mod mounts;
mod names;
mod save;
mod sys;

use super::offline::{nothing, succeed};
use super::{die, lock, on_big_stack, takeovers};
pub use content::dm_aoc_usable;
use mounts::{Table, matches};
use rt_config::log::log;
use std::borrow::Cow;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

const OK: u32 = 0;
const FAIL: u32 = 0x2a2;
// Module 2 (fs), description 1
const PATH_NOT_FOUND: u32 = 0x202;
const PATH_EXISTS: u32 = 0x402;
/// Description 8.
const DIRECTORY_NOT_EMPTY: u32 = 0x1002;
/// Description 60.
const MOUNT_NAME_EXISTS: u32 = 0x7802;
/// Description 1002.
const TARGET_NOT_FOUND: u32 = 0x7d402;
/// Description 6065.
const INVALID_MOUNT_NAME: u32 = 0x2f_6202;

const READ: c_int = 1;
const WRITE_OR_APPEND: c_int = 2 | 4;
/// `DirectoryEntryType` of a file; a folder's is 0.
const FILE: i8 = 1;

/// The longest path on the host and its NUL.
const PATH_MAX: usize = 1024;

// The flags of an image's entry. In the image: the file failed a hash check when the image was made and was written as read
const FLAG_DAMAGED: u8 = 1;
// In memory only: the log has named it; compressed, `at` is its number (nup_image.rs); a file of the dumps (nsp)
const FLAG_REPORTED: u8 = 2;
const FLAG_ZSTD: u8 = 4;
const FLAG_NSP: u8 = 8;
// Its first bytes were looked at, and are no zstd frame's
const FLAG_CHECKED: u8 = 0x10;
const FLAG_BADZSTD: u8 = 0x20;

unsafe extern "C" {
    /// `main.c`: `struct dm_flags`; the third is `DM_FS`.
    static g_flag: [AtomicI32; 6];
    static g_t0_ns: u64;
    safe fn now_ns() -> u64;
    /// `hle_thread.c`: the game's thread asked a service, whose thread takes a core for a while; and one for its save.
    safe fn dm_thread_service_request();
    safe fn dm_thread_save_request();
    /// `crash.c`: the host is about to write to the game's memory, which the graphics may have write-protected.
    safe fn dm_guest_write_prepare(address: usize, n: usize);
}

fn prepare(to: *mut c_void, size: usize) {
    dm_guest_write_prepare(to.addr(), size);
}

/// What the profile says of the game.
struct Profile {
    program: u64,
    title: &'static CStr,
    /// Other files for damaged ones of the RomFS.
    subst: &'static CStr,
}
static PROFILE: OnceLock<Profile> = OnceLock::new();

/// Called once before the game starts.
///
/// # Safety
/// `title` and `subst` are C strings that stay.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_fs_init(program: u64, title: *const c_char, subst: *const c_char) {
    // SAFETY: the caller's contract.
    let (title, subst) = unsafe { (CStr::from_ptr(title), CStr::from_ptr(subst)) };
    let _ = PROFILE.set(Profile {
        program,
        title,
        subst,
    });
}

/// The title the dumps must have: `DM_PROGRAM_ID`, or the profile's.
fn program_of_run() -> u64 {
    match rt_config::env_store::fs().program {
        // SAFETY: a C string.
        Some(id) => unsafe { libc::strtoull(id.as_ptr(), std::ptr::null_mut(), 16) },
        None => PROFILE.get().map_or(0, |p| p.program),
    }
}

/// `DM_FS`: a line for every open, and for what is not found.
fn verbose() -> bool {
    // SAFETY: main.c's, set before the game starts.
    let flags = unsafe { &g_flag };
    flags[2].load(Relaxed) != 0
}

fn since_start(at: u64) -> f64 {
    // SAFETY: main.c's, set before the game starts.
    at.wrapping_sub(unsafe { g_t0_ns }) as f64 / 1e9
}

fn clock_s() -> f64 {
    since_start(now_ns())
}

/// On Horizon a file's handle is a pointer to the SDK's own object, with low bits clear, and a game may use them: Metroid Prime 4 masks them off
/// before ReadFile, which read image entry 7 as entry 0 (another file, then a null pointer at boot). The game sees the host's handle
/// shifted left by 4.
fn out(handle: u64) -> u64 {
    handle << 4
}
fn incoming(handle: u64) -> u64 {
    handle >> 4
}

/// The game's path; for null the text the log has, which is no path of any mount.
///
/// # Safety
/// `path` is null or a C string that stays as long as the call.
unsafe fn text<'a>(path: *const c_char) -> &'a [u8] {
    if path.is_null() {
        return b"(null)";
    }
    // SAFETY: the caller's contract.
    unsafe { CStr::from_ptr(path) }.to_bytes()
}

/// A mount's name, empty for null.
///
/// # Safety
/// As [`text`].
unsafe fn mount_name<'a>(name: *const c_char) -> &'a [u8] {
    if name.is_null() {
        return b"";
    }
    // SAFETY: the caller's contract.
    unsafe { CStr::from_ptr(name) }.to_bytes()
}

fn show(text: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(text)
}

/// The Result for an errno. Games probe with "not found", so that has a line only with `DM_FS`.
fn answer(op: &str, path: &[u8], errno: c_int) -> u32 {
    match errno {
        libc::ENOENT | libc::ENOTDIR => {
            if verbose() {
                log(format_args!("fs {op} not found: {}", show(path)));
            }
            PATH_NOT_FOUND
        }
        libc::EEXIST => PATH_EXISTS,
        _ => {
            log(format_args!("fs {op} {} failed errno={errno}", show(path)));
            FAIL
        }
    }
}

/// [`answer`] for a change the storage may have refused, to a save or not.
fn refused(table: &Table, op: &str, path: &[u8], errno: c_int) -> u32 {
    note_refused(table, path, errno);
    answer(op, path, errno)
}

/// The game seldom looks at the result, and a Commit of the rest would be a save without that file: the next Commit of the save `path` is in is
/// refused, as after a failed write. An answer the game asked for ("not found", "exists", "not empty") is none.
fn note_refused(table: &Table, path: &[u8], errno: c_int) {
    use libc::{EDQUOT, EIO, EMFILE, ENFILE, ENOMEM, ENOSPC};
    if matches!(errno, ENOSPC | EDQUOT | EIO | EMFILE | ENFILE | ENOMEM) {
        for m in table.mounts.iter().filter(|m| matches(m, path)) {
            if let Some(txn) = m.txn {
                save::TXNS[txn].fail(errno);
            }
        }
    }
}

// ---------- What has one answer for all mounts ----------

/// The SDK's C library asks for the longest path and name next (sdk+0x8f17c..0x8f254).
unsafe extern "C" fn longest(out: *mut u64, _path: *const c_char) -> u32 {
    // SAFETY: the game's room for the answer.
    unsafe { out.write(0x300) };
    OK
}

/// "No limit in UTF-16" skips that check.
unsafe extern "C" fn no_utf16_limit(limited: *mut u8, out: *mut u64, _path: *const c_char) -> u32 {
    // SAFETY: the game's room for the answers.
    unsafe {
        limited.write(0);
        out.write(0x300);
    }
    OK
}

/// The flag marks save data the system restored from a backup; the host never does.
unsafe extern "C" fn never_restored(out: *mut u8, _name: *const c_char) -> u32 {
    // SAFETY: the game's room for the answer.
    unsafe { out.write(0) };
    OK
}

/// No access log.
extern "C" fn no() -> u32 {
    0
}

// A path on the host has up to 1,024 bytes and one open takes a few of them, while a game's save thread can have as little as 8 KB of stack
// (Super Mario 3D World + Bowser's Fury).
on_big_stack! {
    content_rom_cache_size_big "pn_fs_content_rom_cache_size_bs" content::rom_cache_size;
    content_mount_rom_big "pn_fs_content_mount_rom_bs" content::mount_rom;
    content_mount_rom_of_big "pn_fs_content_mount_rom_of_bs" content::mount_rom_of;
    content_rom_cache_size_of_big "pn_fs_content_rom_cache_size_of_bs" content::rom_cache_size_of;
    content_add_on_cache_size_big "pn_fs_content_add_on_cache_size_bs" content::add_on_cache_size;
    content_mount_add_on_big "pn_fs_content_mount_add_on_bs" content::mount_add_on;
    content_system_data_cache_size_big "pn_fs_content_system_data_cache_size_bs" content::system_data_cache_size;
    content_mount_system_data_big "pn_fs_content_mount_system_data_bs" content::mount_system_data;
    mounts_is_mounted_big "pn_fs_mounts_is_mounted_bs" mounts::is_mounted;
    mounts_is_path_mounted_big "pn_fs_mounts_is_path_mounted_bs" mounts::is_path_mounted;
    content_mount_sd_card_big "pn_fs_content_mount_sd_card_bs" content::mount_sd_card;
    content_mount_temporary_big "pn_fs_content_mount_temporary_bs" content::mount_temporary;
    content_mount_ram_disk_big "pn_fs_content_mount_ram_disk_bs" content::mount_ram_disk;
    content_create_cache_big "pn_fs_content_create_cache_bs" content::create_cache;
    content_mount_cache_big "pn_fs_content_mount_cache_bs" content::mount_cache;
    content_mount_cache_0_big "pn_fs_content_mount_cache_0_bs" content::mount_cache_0;
    content_cache_limits_big "pn_fs_content_cache_limits_bs" content::cache_limits;
    content_extend_big "pn_fs_content_extend_bs" content::extend;
    save_ensure_big "pn_fs_save_ensure_bs" save::ensure;
    save_exists_for_big "pn_fs_save_exists_for_bs" save::exists_for;
    save_mount_read_only_big "pn_fs_save_mount_read_only_bs" save::mount_read_only;
    save_mount_user_big "pn_fs_save_mount_user_bs" save::mount_user;
    save_mount_device_big "pn_fs_save_mount_device_bs" save::mount_device;
    content_extend_device_big "pn_fs_content_extend_device_bs" content::extend_device;
    save_commit_one_big "pn_fs_save_commit_one_bs" save::commit_one;
    save_commit_list_big "pn_fs_save_commit_list_bs" save::commit_list;
    save_commit_option_big "pn_fs_save_commit_option_bs" save::commit_option;
    mounts_unmount_big "pn_fs_mounts_unmount_bs" mounts::unmount;
    files_open_big "pn_fs_files_open_bs" files::open;
    files_read_big "pn_fs_files_read_bs" files::read;
    files_write_big "pn_fs_files_write_bs" files::write;
    files_size_big "pn_fs_files_size_bs" files::size;
    files_set_size_big "pn_fs_files_set_size_bs" files::set_size;
    files_flush_big "pn_fs_files_flush_bs" files::flush;
    files_close_big "pn_fs_files_close_bs" files::close;
    files_open_mode_big "pn_fs_files_open_mode_bs" files::open_mode;
    files_create_file_big "pn_fs_files_create_file_bs" files::create_file;
    files_delete_file_big "pn_fs_files_delete_file_bs" files::delete_file;
    files_create_folder_big "pn_fs_files_create_folder_bs" files::create_folder;
    content_delete_cache_big "pn_fs_content_delete_cache_bs" content::delete_cache;
    files_delete_tree_big "pn_fs_files_delete_tree_bs" files::delete_tree;
    files_empty_folder_big "pn_fs_files_empty_folder_bs" files::empty_folder;
    files_delete_empty_folder_big "pn_fs_files_delete_empty_folder_bs" files::delete_empty_folder;
    files_rename_file_big "pn_fs_files_rename_file_bs" files::rename_file;
    files_rename_folder_big "pn_fs_files_rename_folder_bs" files::rename_folder;
    files_entry_type_big "pn_fs_files_entry_type_bs" files::entry_type;
    dirs_open_big "pn_fs_dirs_open_bs" dirs::open;
    dirs_read_big "pn_fs_dirs_read_bs" dirs::read;
    dirs_close_big "pn_fs_dirs_close_bs" dirs::close;
    content_mount_rom_plain_big "pn_fs_content_mount_rom_plain_bs" content::mount_rom_plain;
    files_read_exact_big "pn_fs_files_read_exact_bs" files::read_exact;
    files_read_option_big "pn_fs_files_read_option_bs" files::read_option;
    files_read_exact_option_big "pn_fs_files_read_exact_option_bs" files::read_exact_option;
    dirs_count_big "pn_fs_dirs_count_bs" dirs::count;
    save_exists_for_user_big "pn_fs_save_exists_for_user_bs" save::exists_for_user;
}

// The host reads through the page cache, so the SDK's read caches (Big Brain Academy, DRAGON QUEST XI S) are left unused, and so is the read priority.
takeovers! { pn_hle_fs_force:
    c"_ZN2nn2fs22QueryMountRomCacheSizeEPm" => content_rom_cache_size_big, c"fsp-srv; rom reads the host directory directly, the cache gets only the minimum size";
    c"_ZN2nn2fs8MountRomEPKcPvm" => content_mount_rom_big, c"fsp-srv; rom → host RomFS directory";
    c"_ZN2nn2fs8MountRomEPKciPvm" => content_mount_rom_of_big, c"fsp-srv; rom of program index n → DM_ROMFS_PROGRAM_<n> (DM_ROMFS for 0)";
    c"_ZN2nn2fs22QueryMountRomCacheSizeEPmi" => content_rom_cache_size_of_big, c"fsp-srv; the cache gets only the minimum size (overload with a program index)";
    c"_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi" => content_add_on_cache_size_big, c"fsp-srv; add-on content reads the host directory directly, the cache is the size of its RomFS file table";
    c"_ZN2nn2fs17MountAddOnContentEPKciPvm" => content_mount_add_on_big, c"fsp-srv; add-on content → DM_AOC_DIR/<index> (read-only)";
    c"_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE" => content_system_data_cache_size_big, c"fsp-srv; system data reads the host directory directly, the cache is the size of its RomFS file table";
    c"_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdEPvm" => content_mount_system_data_big, c"fsp-srv; system data: the host's MiiModel stand-in, nothing else";
    c"_ZN2nn2fs9IsMountedEPKc" => mounts_is_mounted_big, c"fsp-srv; looks up the host mount table";
    c"_ZN2nn2fs13IsPathMountedEPKc" => mounts_is_path_mounted_big, c"fsp-srv; looks up the host mount table";
    c"_ZN2nn2fs16GetPathLengthMaxEPmPKc" => longest, c"fsp-srv; every host mount takes Horizon's 0x300-byte paths";
    c"_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc" => longest, c"fsp-srv; every host mount takes Horizon's 0x300-byte entry names";
    c"_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc" => no_utf16_limit, c"fsp-srv; host mounts have no UTF-16 path limit";
    c"_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc" => no_utf16_limit, c"fsp-srv; host mounts have no UTF-16 entry name limit";
    c"_ZN2nn2fs19MountSdCardForDebugEPKc" => content_mount_sd_card_big, c"fsp-srv; the SD card → host directory DM_SDCARD, the mods' SD card files first";
    c"_ZN2nn2fs11MountSdCardEPKc" => content_mount_sd_card_big, c"fsp-srv; the SD card → host directory DM_SDCARD, the mods' SD card files first";
    c"_ZN2nn2fs21MountTemporaryStorageEPKc" => content_mount_temporary_big, c"fsp-srv; temporary storage → host directory";
    c"_ZN2nn2fs12MountRamDiskEPKcPvm" => content_mount_ram_disk_big, c"RAM disk: a fresh writable host scratch directory, removed at unmount";
    c"_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE" => succeed, c"fsp-srv; cache storage list: reports none";
    c"_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi" => content::cache_list, c"fsp-srv; cache storage list: reports none";
    c"_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE" => nothing, c"fsp-srv; cache storage list";
    c"_ZN2nn2fs18CreateCacheStorageEill" => content_create_cache_big, c"fsp-srv; cache storage → host directory";
    c"_ZN2nn2fs17MountCacheStorageEPKci" => content_mount_cache_big, c"fsp-srv; cache storage → host directory";
    c"_ZN2nn2fs17MountCacheStorageEPKc" => content_mount_cache_0_big, c"fsp-srv; cache storage 0 → host directory (SDK 11 one-argument form, Monster Hunter Rise)";
    c"_ZN2nn2fs15GetSaveDataSizeEPlS1_RKNS_7account3UidE" => content::sizes, c"fsp-srv; save data size: 256 MB data + 256 MB journal";
    c"_ZN2nn2fs18GetSaveDataSizeMaxEPlS1_" => content::sizes, c"fsp-srv; largest save data size: 256 MB data + 256 MB journal";
    c"_ZN2nn2fs18GetCacheStorageMaxEPiPl" => content_cache_limits_big, c"fsp-srv; cache storage limits from the game's control data (NACP)";
    c"_ZN2nn2fs19GetCacheStorageSizeEPlS1_i" => content::sizes, c"fsp-srv; cache storage size: 256 MB data + 256 MB journal";
    c"_ZN2nn2fs16GetFreeSpaceSizeEPlPKc" => content::free_space, c"fsp-srv; free space of a mount: 256 MB (the host directory has no size limit of its own)";
    c"_ZN2nn2fs14ExtendSaveDataERKNS_7account3UidEll" => content_extend_big, c"fsp-srv; extend save data: the host directory has no size limit";
    c"_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE" => save_ensure_big, c"fsp-srv; the user's save directory (the first user's is made at mount time)";
    c"_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE" => save_exists_for_big, c"fsp-srv; only this game's own save data exists, a user's once made";
    c"_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE" => save_mount_read_only_big, c"fsp-srv; mount this program's committed save read-only; another program's: none";
    c"_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE" => save_mount_user_big, c"fsp-srv; save data → the user's host directory (DM_SAVE for the first user)";
    c"_ZN2nn2fs19MountDeviceSaveDataEPKc" => save_mount_device_big, c"fsp-srv; device save data → the host save directory (one player, as the account save), or a save of its own when main mounts account save data too";
    c"_ZN2nn2fs21GetDeviceSaveDataSizeEPlS1_" => content::sizes, c"fsp-srv; device save data size: 256 MB data + 256 MB journal";
    c"_ZN2nn2fs20ExtendDeviceSaveDataEll" => content_extend_device_big, c"fsp-srv; extend device save data: the host directory has no size limit";
    c"_ZN2nn2fs22GetSaveDataRestoreFlagEPbPKc" => never_restored, c"fsp-srv; save data restored from a backup: never";
    c"_ZN2nn2fs6CommitEPKc" => save_commit_one_big, c"fsp-srv; transactional save: the whole work directory tree is cloned, then swapped atomically with the committed directory (renamex_np RENAME_SWAP)";
    c"_ZN2nn2fs6CommitEPKPKci" => save_commit_list_big, c"fsp-srv; commit a validated mount list sharing one host save transaction; independent multi-save commits are unsupported";
    c"_ZN2nn2fs6CommitEPKcRKNS0_12CommitOptionE" => save_commit_option_big, c"fsp-srv; same as Commit (the option only clears the restore flag)";
    c"_ZN2nn2fs14CommitSaveDataEPKc" => save_commit_one_big, c"fsp-srv; same as Commit (SDK 11's old name)";
    c"_ZN2nn2fs7UnmountEPKc" => mounts_unmount_big, c"fsp-srv; frees a non-save mount (closing its image once open files close); with more than one user, frees a save's name (dropping uncommitted writes)";
    c"_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci" => files_open_big, c"fsp-srv → open(2)";
    c"_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm" => files_read_big, c"fsp-srv → pread(2)";
    c"_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE" => files_write_big, c"fsp-srv → pwrite(2)";
    c"_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE" => files_size_big, c"fsp-srv → fstat(2)";
    c"_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl" => files_set_size_big, c"fsp-srv → ftruncate(2)";
    c"_ZN2nn2fs9FlushFileENS0_10FileHandleE" => files_flush_big, c"fsp-srv; host writes are already in the page cache, flushing is a no-op";
    c"_ZN2nn2fs9CloseFileENS0_10FileHandleE" => files_close_big, c"fsp-srv → close(2)";
    c"_ZN2nn2fs15GetFileOpenModeENS0_10FileHandleE" => files_open_mode_big, c"fsp-srv; the open mode is recorded by the host";
    c"_ZN2nn2fs10CreateFileEPKcl" => files_create_file_big, c"fsp-srv → open(O_CREAT|O_EXCL)+ftruncate";
    c"_ZN2nn2fs10DeleteFileEPKc" => files_delete_file_big, c"fsp-srv → unlink(2)";
    c"_ZN2nn2fs15CreateDirectoryEPKc" => files_create_folder_big, c"fsp-srv → mkdir(2)";
    c"_ZN2nn2fs18DeleteCacheStorageEi" => content_delete_cache_big, c"fsp-srv; cache storage → deletes the host directory";
    c"_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc" => files_delete_tree_big, c"fsp-srv → recursive delete (only inside writable mounts)";
    c"_ZN2nn2fs25CleanDirectoryRecursivelyEPKc" => files_empty_folder_big, c"fsp-srv → recursively deletes the directory's contents and keeps the directory (only inside writable mounts)";
    c"_ZN2nn2fs25EnableGlobalFileDataCacheEPvm" => nothing, c"fsp-srv global read cache; unused by the host";
    c"_ZN2nn2fs29EnableIndividualFileDataCacheEPKcPvm" => succeed, c"fsp-srv read cache for one file; unused by the host";
    c"_ZN2nn2fs30DisableIndividualFileDataCacheEPKc" => nothing, c"fsp-srv read cache for one file; unused by the host";
    c"_ZN2nn2fs26DisableGlobalFileDataCacheEv" => nothing, c"fsp-srv global read cache; unused by the host (DRAGON QUEST XI S's nninitStartup turns it off again after its start-up thread)";
    c"_ZN2nn2fs15DeleteDirectoryEPKc" => files_delete_empty_folder_big, c"fsp-srv → rmdir(2) (the directory must be empty)";
    c"_ZN2nn2fs10RenameFileEPKcS2_" => files_rename_file_big, c"fsp-srv → rename(2)";
    c"_ZN2nn2fs15RenameDirectoryEPKcS2_" => files_rename_folder_big, c"fsp-srv → rename(2) of a directory";
    c"_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc" => files_entry_type_big, c"fsp-srv → stat(2)";
    c"_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci" => dirs_open_big, c"fsp-srv → opendir(3)";
    c"_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl" => dirs_read_big, c"fsp-srv → readdir(3)";
    c"_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE" => dirs_close_big, c"fsp-srv → closedir(3)";
    c"_ZN2nn2fs8MountRomEPKc" => content_mount_rom_plain_big, c"fsp-srv; rom → host RomFS directory (overload without the cache arguments)";
    c"_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm" => files_read_exact_big, c"fsp-srv → pread(2), must read in full";
    c"_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE" => files_read_option_big, c"fsp-srv → pread(2) (overload with read options, which the host ignores)";
    c"_ZN2nn2fs8ReadFileENS0_10FileHandleElPvmRKNS0_10ReadOptionE" => files_read_exact_option_big, c"fsp-srv: exact read with read options";
    c"_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE" => dirs_count_big, c"fsp-srv; directory entry count (filtered by the mode given at open, read position untouched)";
    c"_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE" => save_exists_for_user_big, c"fsp-srv; save data exists: the first user's always, another user's once made (returns bool)";
    c"_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE" => nothing, c"fsp-srv; file read priority, ignored by the host";
    c"_ZN2nn2fs6detail18IsEnabledAccessLogEj" => no, c"fsp-srv; access log always off (returns bool)";
    c"_ZN2nn2fs6detail18IsEnabledAccessLogEv" => no, c"fsp-srv; access log always off (returns bool)";
}
