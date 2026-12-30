// SPDX-License-Identifier: GPL-3.0-only
// The transaction and what it was checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! Save data as a transaction. On a console a save can be rolled back as a whole before its Commit, and after a crash a mount sees the version of
//! the last Commit. Here the committed folder (`$DM_SAVE`) is copied to `<save>.work` at the mount, and the game reads and writes the copy. A
//! Commit copies what changed to `<save>.new` and swaps that with the committed folder; killed at any moment, the committed folder is the old
//! version or the new one, never a mix. The next mount clears what a killed run left, and finishes a swap that had its journal
//! (`.pend1`, `.pend2`; `plat_android.c`).
//!
//! On a console the space of a save is reserved and an overwrite cannot fail, so games do not look at the results of WriteFile and SetFileSize and
//! commit all the same. When the host cannot write, the next Commit is refused: the committed version stays, the work folder is copied from it
//! again, and the player is told. The game's next save is taken as usual. Each save keeps its own first error.

use super::mounts::{CHANGES, How, Locked, MAX_MOUNT, MOUNT_NAME, Mount, TABLE, mount, table};
use super::sys::{Sys, c, cut, errno, exists, mkdir, rm_tree, stat, unlink};
use super::{
    FAIL, INVALID_MOUNT_NAME, OK, PATH_MAX, PROFILE, TARGET_NOT_FOUND, die, dm_thread_save_request,
    dm_thread_service_request, lock, mount_name, show,
};
use crate::account::PnUid;
use crate::host_os::account::dm_account_save_dir;
use crate::save_notice::pn_hz_save_failed;
use crate::save_sync::{Pair, Platform, sync};
use rt_config::env_store::{self, leading};
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU16, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, Once, OnceLock, PoisonError, RwLock, RwLockReadGuard, TryLockError};

unsafe extern "C" {
    // plat_android.c: the copies and the swap. 0, or below 0 with errno; plat_clone_changed 1 when nothing changed, plat_rename_swap -2 when it failed
    // behind its journal's marker
    fn plat_clone_tree(from: *const c_char, to: *const c_char) -> c_int;
    fn plat_update_tree(from: *const c_char, to: *const c_char) -> c_int;
    fn plat_clone_changed(from: *const c_char, base: *const c_char, to: *const c_char) -> c_int;
    fn plat_rename_swap(new: *const c_char, save: *const c_char) -> c_int;
    fn plat_swap_recover(save: *const c_char);
    safe fn plat_clock_ns(clock: libc::clockid_t) -> u64;
    /// `crash.c`: what every thread of the game waits for.
    fn crash_dump_now(why: *const c_char);
    /// `loader.c`: whether main imports a function whose name begins so.
    fn dm_game_imports(prefix: *const c_char) -> c_int;
}

/// A save's transaction, in the place of the mount that began it.
pub struct Txn {
    /// Held by each write to the save's files, and alone by a Commit.
    writes: RwLock<()>,
    /// The errno of the first write that failed since the last Commit.
    failed: AtomicI32,
    first_write_ns: AtomicU64,
    /// A transaction is here, not a mount of another kind.
    begun: AtomicBool,
    /// The journal that blocks its Commits was said.
    journal_said: AtomicBool,
    name: Mutex<Vec<u8>>,
}

pub static TXNS: [Txn; MAX_MOUNT] = [const {
    Txn {
        writes: RwLock::new(()),
        failed: AtomicI32::new(0),
        first_write_ns: AtomicU64::new(0),
        begun: AtomicBool::new(false),
        journal_said: AtomicBool::new(false),
        name: Mutex::new(Vec::new()),
    }
}; MAX_MOUNT];

/// Descriptor to its transaction plus 1, 0 for none.
static FILES: [AtomicU16; 65536] = [const { AtomicU16::new(0) }; 65536];
/// Writes to all saves so far.
static WRITES: AtomicU32 = AtomicU32::new(0);
pub static COMMITS: AtomicU64 = AtomicU64::new(0);
static LAST_COMMIT_NS: AtomicU64 = AtomicU64::new(0);

fn clock() -> u64 {
    plat_clock_ns(libc::CLOCK_MONOTONIC)
}

impl Txn {
    pub fn clear(&self) {
        self.begun.store(false, SeqCst);
        self.failed.store(0, SeqCst);
        self.first_write_ns.store(0, SeqCst);
    }

    pub fn start(&self, name: &[u8]) {
        self.journal_said.store(false, SeqCst);
        *lock(&self.name) = name.to_vec();
        self.begun.store(true, SeqCst);
    }

    /// The name was unmounted.
    pub fn unnamed(&self, name: &[u8]) {
        let mut mine = lock(&self.name);
        if *mine == name {
            mine.clear();
        }
    }

    /// A write failed: the next Commit is refused.
    pub fn fail(&self, errno: c_int) {
        let errno = if errno == 0 { libc::EIO } else { errno };
        let _ = self.failed.compare_exchange(0, errno, SeqCst, SeqCst);
    }

    /// Held by a write to one of its files.
    pub fn write(&self) -> RwLockReadGuard<'_, ()> {
        self.writes.read().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The transaction of an open file, by the low bits of its handle.
pub fn of_file(handle: u64) -> Option<&'static Txn> {
    let token = FILES[handle as usize & 0xffff].load(SeqCst);
    TXNS.get(usize::from(token).checked_sub(1)?)
}

pub fn set_file(handle: u64, txn: Option<usize>) {
    let token = txn.map_or(0, |t| t as u16 + 1);
    FILES[handle as usize & 0xffff].store(token, SeqCst);
}

pub fn open_files(txn: usize) -> usize {
    let token = txn as u16 + 1;
    FILES.iter().filter(|f| f.load(SeqCst) == token).count()
}

/// The player is told by the launcher (`nxhost_save_failed_callback`), on the game's thread. Negative: the save cannot be written until the next
/// start.
pub fn tell(errno: c_int) {
    let who = if pn_hz_save_failed(errno) {
        "told"
    } else {
        "not told, no launcher listens"
    };
    log(format_args!(
        "[RED] the game could not save (errno={errno}): the player is {who}"
    ));
}

/// `DM_TEST_FS_FAILAT=<step>[:<count>][,...]`: the tests let a step of a save fail with ENOSPC, the first `count` times (1 without it).
pub fn test_fail(step: &str) -> bool {
    static COUNTS: Mutex<(Vec<u8>, [i64; 8])> = Mutex::new((Vec::new(), [0; 8]));
    let Some(spec) = env_store::fs_test_fail_at().filter(|s| !s.is_empty()) else {
        return false;
    };
    let mut counts = lock(&COUNTS);
    if counts.0 != spec.to_bytes() {
        *counts = (spec.to_bytes().to_vec(), [0; 8]); // new steps count from 0
    }
    let (spec, counts) = &mut *counts;
    for (one, count) in spec.split(|&b| b == b',').zip(counts) {
        let limit = match one.strip_prefix(step.as_bytes()) {
            Some([]) => 1,
            Some([b':', n @ ..]) => leading(n),
            _ => continue,
        };
        if *count >= limit {
            return false;
        }
        *count += 1;
        log(format_args!(
            "DM_TEST_FS_FAILAT: {step} fails with ENOSPC (#{count})"
        ));
        return true;
    }
    false
}

fn clone_tree(from: &[u8], to: &[u8]) -> Sys {
    let (from, to) = (c(from), c(to));
    // SAFETY: C strings.
    match unsafe { plat_clone_tree(from.as_ptr(), to.as_ptr()) } {
        0 => Ok(()),
        _ => Err(errno()),
    }
}

/// What `plat_rename_swap` answers, and its errno.
fn swap(new: &[u8], save: &[u8]) -> (c_int, c_int) {
    let (new, save) = (c(new), c(save));
    // SAFETY: C strings.
    let r = unsafe { plat_rename_swap(new.as_ptr(), save.as_ptr()) };
    (r, errno())
}

/// What `errno ? errno : EIO` is in C.
fn or_io(errno: c_int) -> c_int {
    if errno == 0 { libc::EIO } else { errno }
}

fn clear(path: &[u8]) -> Sys {
    if exists(path) { rm_tree(path) } else { Ok(()) }
}

/// Finishes the swap a commit that was killed or failed left behind its journal's marker, then says whether a marker is still there: the
/// committed folder is a mix until it is gone, and nothing may be copied from it.
fn journal_pending(save: &[u8]) -> bool {
    // SAFETY: a C string.
    unsafe { plat_swap_recover(c(save).as_ptr()) };
    [&b".pend1"[..], b".pend2"].iter().any(|end| {
        let marker = c(&[save, end].concat());
        // SAFETY: a C string.
        let there = unsafe { libc::access(marker.as_ptr(), libc::F_OK) } == 0;
        there || !matches!(errno(), libc::ENOENT | libc::ENOTDIR)
    })
}

/// The work folder of a save, copied from the committed one. When that cannot be (it happens with a full storage) the save is mounted read-only and
/// the errno is the answer: saves still read, every write fails, and the committed version is not touched.
pub fn begin(dir: &[u8]) -> Sys<Vec<u8>> {
    let work = [dir, b".work"].concat();
    let new = [dir, b".new"].concat();
    // A journal that cannot be finished still needs its .new: it stays, and so does the save, for the next mount.
    let pending = journal_pending(dir);
    // The journal of a copy that was stopped goes: the work folder is made again.
    for end in [&b".pend1"[..], b".pend2"] {
        let _ = unlink(&[&work, end].concat());
    }
    let _ = clear(&[&work[..], b".re"].concat());
    let _ = mkdir(dir);
    let made = || {
        if pending {
            return Err((
                libc::EIO,
                "an earlier commit's journal (.pend1 / .pend2) could not be finished; it and its .new are kept and the next mount finishes it",
            ));
        }
        // SAFETY: C strings.
        let fresh =
            exists(&work) && unsafe { plat_update_tree(c(dir).as_ptr(), c(&work).as_ptr()) == 0 };
        if !fresh {
            clear(&work).map_err(|e| {
                (
                    e,
                    "cannot clear the work directory left over from last time",
                )
            })?;
        }
        clear(&new).map_err(|e| (e, "cannot clear the .new left over from last time"))?;
        if fresh {
            return Ok(());
        }
        let copied = if test_fail("mountclone") {
            Err(libc::ENOSPC)
        } else {
            clone_tree(dir, &work)
        };
        copied.map_err(|e| {
            let why = if e == libc::ENOTSUP {
                "the save folder's filesystem cannot clone directories (save transactions need APFS: set DM_SAVE to a folder on an APFS volume)"
            } else {
                "cloning the work directory failed"
            };
            (e, why)
        })
    };
    let Err((e, why)) = made() else {
        return Ok(work);
    };
    let e = or_io(e);
    log(format_args!(
        "[RED] save transaction: {why} ({}, errno={e}) -- mounting the committed directory {} read-only instead: saves cannot be written this session, the committed version is unchanged",
        show(&work),
        show(dir)
    ));
    Err(e)
}

/// 1: a Commit is in progress, or a save has writes without one. A host that has to end asks, so that the save can be finished first
/// (`vka_dev.c` hang_save_wait).
#[unsafe(no_mangle)]
pub extern "C" fn dm_fs_save_busy() -> c_int {
    if matches!(CHANGES.try_lock(), Err(TryLockError::WouldBlock)) {
        return 1;
    }
    let busy = |t: &Txn| t.begun.load(SeqCst) && t.first_write_ns.load(SeqCst) != 0;
    c_int::from(TXNS.iter().any(busy))
}

/// The cloud sender's copy of a committed save. A Commit holds both locks for its copy and swap, so this is one whole committed version, and
/// never the half state of a commit that failed behind its marker.
unsafe extern "C" fn clone_committed(dir: *const c_char, to: *const c_char) -> c_int {
    let _paths = lock(&TABLE);
    let _changes = lock(&CHANGES);
    // SAFETY: the sender's C strings.
    if journal_pending(unsafe { CStr::from_ptr(dir) }.to_bytes()) {
        crate::romfs_image::set_errno(libc::EIO);
        return -1;
    }
    // SAFETY: as above.
    unsafe { plat_clone_tree(dir, to) }
}

/// Refused after a failed write: the committed version is copied beside the work folder and swapped with it. When that fails too the work folder
/// stays, and so does the mark: the next Commit is refused again and tries once more.
fn refuse(txn: usize, m: &Mount, failed: c_int) {
    let open = open_files(txn); // their descriptors point into the old work folder afterwards
    let copy = [&m.dir[..], b".re"].concat();
    let again = || {
        clear(&copy)?;
        if journal_pending(&m.commit) {
            return Err(libc::EIO);
        }
        let copied = if test_fail("reclone") {
            Err(libc::ENOSPC)
        } else {
            clone_tree(&m.commit, &copy)
        };
        if let Err(e) = copied {
            let _ = rm_tree(&copy);
            return Err(e);
        }
        let (swapped, e) = swap(&copy, &m.dir);
        if swapped != -2 {
            let _ = rm_tree(&copy); // -2: its journal needs it
        }
        if swapped == 0 { Ok(()) } else { Err(e) }
    };
    let copied = again().map_err(or_io);
    if let Err(e) = copied {
        TXNS[txn].fail(failed);
        log(format_args!(
            "[RED] save transaction: recloning the work directory failed errno={e} -- the work directory is left as it is and stays tainted (the next commit is refused again and retries), the committed version is unchanged"
        ));
    }
    log(format_args!(
        "[RED] save commit refused: a save write failed in this transaction errno={failed}; the committed version is unchanged, the work directory {}{}",
        if copied.is_err() {
            "could not be recloned (see the previous line)"
        } else {
            "was recloned from the committed version"
        },
        if open != 0 {
            "; [RED] save files are still open"
        } else {
            ""
        }
    ));
}

/// Commits the transaction of mount `at`, with both locks held; the errno for the player, 0 for none. The swap syncs every file to the storage
/// (up to 1.6 s in players' logs) and no longer needs the work folder, so from there on the game's other files and the save's own writes
/// go on; `CHANGES` keeps mounts, other Commits and the cloud's sender out. Only a read-only mount of the committed folder keeps the paths held.
fn commit(mut locked: Locked, at: usize) -> (u32, c_int) {
    let mounts = &table(&mut locked).mounts;
    let m = &mounts[at];
    let Some(at) = m.txn else {
        return (FAIL, 0);
    };
    let txn = &TXNS[at];
    let asked = clock();
    let writes = txn.writes.write().unwrap_or_else(PoisonError::into_inner);
    let start = clock();
    let waited = start.wrapping_sub(asked) / 1_000_000;
    if waited >= 500 {
        log(format_args!(
            "save commit: waited {waited} ms for a save write in progress"
        ));
    }
    let start = clock();
    let first_write = txn.first_write_ns.swap(0, SeqCst);
    let failed = txn.failed.swap(0, SeqCst);
    if failed != 0 {
        refuse(at, m, failed);
        return (FAIL, failed);
    }
    let (work, save) = (m.dir.clone(), m.commit.clone());
    let new = [&save[..], b".new"].concat();
    // A game can retry thousands of times: recovery is tried each time, and said once.
    let pending = journal_pending(&save);
    if txn.journal_said.swap(pending, SeqCst) != pending && pending {
        log(format_args!(
            "[RED] save commit: an earlier commit's journal ({}.pend1 / .pend2) could not be finished; commits are refused until recovery succeeds",
            show(&save)
        ));
        return (FAIL, libc::EIO);
    }
    if pending {
        return (FAIL, 0);
    }
    if let Err(e) = clear(&new) {
        log(format_args!(
            "[RED] save commit: cannot clear the {} left over errno={e} (committed version unchanged)",
            show(&new)
        ));
        return (FAIL, or_io(e));
    }
    let read_too = mounts.iter().any(|m| !m.name.is_empty() && m.dir == save);
    let paths = [&work, &save, &new].map(|p| c(p));
    // SAFETY: C strings.
    let mut r =
        unsafe { plat_clone_changed(paths[0].as_ptr(), paths[1].as_ptr(), paths[2].as_ptr()) };
    let mut e = errno();
    let same = r > 0;
    let mut free = None;
    let mut held = Some((locked, writes));
    if r == 0 {
        if !read_too {
            held = None;
            free = Some(clock());
        }
        (r, e) = swap(&new, &save);
    }
    if r != -2 {
        let _ = clear(&new); // a copy cut short by a full storage, or what the swap left in it
    }
    if r != 0 && !same {
        log(format_args!(
            "[RED] save commit: {} errno={e}",
            if r == -2 {
                "the in-place update failed after its journal marker (it is finished at the next commit or mount)"
            } else {
                "the copy or the swap failed (committed version unchanged)"
            }
        ));
        return (FAIL, or_io(e));
    }
    let end = clock();
    static DONE: AtomicU32 = AtomicU32::new(0);
    let us = |from: u64, to: u64| to.wrapping_sub(from) / 1000;
    log(format_args!(
        "save commit #{}: {} {} {} ({} save writes so far) (the game's other files waited {} us; clone + swap {} us, since this transaction's first write {} us)",
        DONE.fetch_add(1, SeqCst) + 1,
        show(&work),
        if same {
            "holds nothing new for"
        } else {
            "swapped atomically into"
        },
        show(&save),
        WRITES.load(SeqCst),
        us(start, free.unwrap_or(end)),
        us(start, end),
        if first_write == 0 {
            0
        } else {
            us(first_write, end)
        }
    ));
    COMMITS.fetch_add(1, SeqCst);
    LAST_COMMIT_NS.store(end, SeqCst);
    sync::save_sync_committed(); // wakes the cloud's sender, which copies the save with clone_committed
    drop(held);
    (OK, 0)
}

pub unsafe extern "C" fn commit_one(name: *const c_char) -> u32 {
    dm_thread_service_request();
    // SAFETY: null or the game's string.
    let bytes = unsafe { mount_name(name) };
    if bytes.is_empty() {
        return INVALID_MOUNT_NAME; // it would match an entry an Unmount freed
    }
    dm_thread_save_request();
    let mut locked = lock(&TABLE);
    let changes = lock(&CHANGES);
    let mounts = &table(&mut locked).mounts;
    let at = mounts.iter().position(|m| m.name == bytes);
    let (r, told) = match at.map(|i| (i, &mounts[i])) {
        Some((i, m)) if !m.commit.is_empty() => {
            // SAFETY: the game's string, not null as it has bytes. A mod library's own file joins this Commit.
            crate::mods::save_commit_extra(unsafe { CStr::from_ptr(name) }, &c(&m.dir));
            commit(locked, i)
        }
        // A save this run cannot write: told each time the game thinks it saved.
        Some((_, m)) => (OK, -m.refused),
        None => (OK, 0), // no transaction: nothing to commit
    };
    drop(changes);
    if told != 0 {
        tell(told);
    }
    r
}

/// A list is one Commit only when all its names are the same save. The whole list is checked first: two saves cannot be swapped as one, so
/// they are refused and neither changes. A writable mount without a transaction is on the disk already.
pub unsafe extern "C" fn commit_list(names: *const *const c_char, count: c_int) -> u32 {
    dm_thread_service_request();
    dm_thread_save_request();
    let Some(count) = usize::try_from(count).ok().filter(|&n| n <= MAX_MOUNT) else {
        return FAIL;
    };
    if count == 0 {
        return OK;
    }
    if names.is_null() {
        return FAIL;
    }
    // SAFETY: the game's list of `count` names.
    let names = unsafe { std::slice::from_raw_parts(names, count) };
    let mut locked = lock(&TABLE);
    let changes = lock(&CHANGES);
    let mounts = &table(&mut locked).mounts;
    let mut told = 0;
    let mut target: Option<usize> = None;
    let mut check = |name: &*const c_char| {
        // SAFETY: null, or a string of the game's of which no more than a name's length is read.
        let name = unsafe {
            if name.is_null() {
                return false;
            }
            crate::host_os::cut(*name, MOUNT_NAME)
        };
        if name.is_empty() || name.len() == MOUNT_NAME {
            return false;
        }
        let Some(i) = mounts.iter().position(|m| m.name == name) else {
            return false;
        };
        let m = &mounts[i];
        if m.read_only {
            told = -m.refused;
            return false;
        }
        if m.commit.is_empty() {
            return true;
        }
        if let Some(t) = target.map(|t| &mounts[t])
            && (t.commit != m.commit || t.dir != m.dir)
        {
            log(format_args!(
                "[RED] Commit mount list spans independent host saves; refused without a partial commit"
            ));
            return false;
        }
        target = target.or(Some(i));
        true
    };
    let good = names.iter().all(&mut check);
    let (r, failed) = match target {
        _ if !good => (FAIL, told),
        Some(i) => commit(locked, i),
        None => (OK, 0),
    };
    drop(changes);
    if failed != 0 {
        tell(failed);
    }
    r
}

/// The option's only flag clears the restore flag, which the host never sets.
pub unsafe extern "C" fn commit_option(name: *const c_char, _option: *const c_void) -> u32 {
    // SAFETY: the game's string.
    unsafe { commit_one(name) }
}

// ---------- The writes of a save ----------

/// A write to a save begins: counted, and the place where the tests kill the process or let it fail (an errno).
pub fn note_write(txn: &Txn) -> Sys {
    static TEST: OnceLock<(u32, u32, c_int)> = OnceLock::new();
    let (kill, fail, errno) = *TEST.get_or_init(|| {
        let (kill, fail) = env_store::save_test();
        let write = |v: Option<&'static CStr>| v?.to_bytes().strip_prefix(b"write:");
        let number = |v: &[u8]| u32::try_from(leading(v)).unwrap_or(0);
        let fail = write(fail);
        let errno = fail.and_then(|v| v.splitn(2, |&b| b == b':').nth(1));
        (
            write(kill).map_or(0, number),
            fail.map_or(0, number),
            errno.map_or(libc::ENOSPC, |v| leading(v) as c_int),
        )
    });
    static WATCH: Once = Once::new();
    WATCH.call_once(watch);
    let n = WRITES.fetch_add(1, SeqCst) + 1;
    let _ = txn
        .first_write_ns
        .compare_exchange(0, clock(), SeqCst, SeqCst);
    if n == kill {
        log(format_args!(
            "DM_TEST_KILL_AT: save write #{n}, calling _exit (simulates being killed mid-write)"
        ));
        // SAFETY: ends the process.
        unsafe { libc::_exit(9) };
    }
    if n == fail {
        log(format_args!(
            "DM_TEST_FS_FAIL: save write #{n} returns failure errno={errno}"
        ));
        return Err(errno);
    }
    Ok(())
}

/// A save that never ends: the game's save manager writes its files, then waits for something before or after its Commit, and its saving icon
/// stays on. Every request was answered, so the log shows nothing. A thread dumps what every thread of the game waits for when a transaction
/// has had writes for `DM_SAVE_WATCH` seconds and no Commit, again at five times that, or `DM_SAVE_DUMP_AFTER` seconds after each Commit. Both
/// are off without their switch: the dump stops each thread for a moment.
fn watch() {
    let (limit, after) = env_store::save_watch();
    let (limit, after) = (limit.max(0) as u64, after.max(0) as u64);
    if limit != 0 || after != 0 {
        let _ = std::thread::Builder::new().spawn(move || watch_saves(limit, after));
    }
}

fn watch_saves(limit: u64, after: u64) {
    let dump = |why: &CStr| {
        // SAFETY: a C string.
        unsafe { crash_dump_now(why.as_ptr()) };
    };
    let mut seen = [(0, 0); MAX_MOUNT];
    let (mut commits, mut waits) = (0, false);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let now = clock();
        for (txn, seen) in TXNS.iter().zip(&mut seen) {
            let first = txn.first_write_ns.load(SeqCst);
            if limit == 0 || first == 0 || now < first || !txn.begun.load(SeqCst) {
                continue;
            }
            let age = (now - first) / 1_000_000_000;
            let name = lock(&txn.name).clone();
            if age >= limit && seen.0 != first {
                seen.0 = first;
                log(format_args!(
                    "[RED] save: {} has had save writes for {age} s and no Commit ({} save writes, {} commits so far): thread state follows",
                    show(&name),
                    WRITES.load(SeqCst),
                    COMMITS.load(SeqCst)
                ));
                dump(c"save writes without Commit");
            } else if age >= limit.saturating_mul(5) && seen.1 != first {
                seen.1 = first;
                log(format_args!(
                    "[RED] save: {} still has no Commit after {age} s: thread state follows",
                    show(&name)
                ));
                dump(c"save writes without Commit, again");
            }
        }
        let count = COMMITS.load(SeqCst);
        if after != 0 && count != commits {
            (commits, waits) = (count, true);
        }
        let last = LAST_COMMIT_NS.load(SeqCst);
        if waits && last != 0 && now >= last && (now - last) / 1_000_000_000 >= after {
            waits = false;
            log(format_args!(
                "save: {after} s since commit #{count}: thread state follows (DM_SAVE_DUMP_AFTER)"
            ));
            dump(c"after a save commit");
        }
    }
}

// ---------- The mounts ----------

/// `DM_SAVE` without the slashes at its end: `.work` and `.new` go behind it.
fn save_root() -> Vec<u8> {
    let Some(save) = env_store::fs().save else {
        die(format_args!(
            "DM_SAVE is not set: point it at a writable copy of a save directory"
        ));
    };
    let mut save = cut(save.to_bytes(), PATH_MAX).to_vec();
    while save.len() > 1 && save.ends_with(b"/") {
        save.pop();
    }
    save
}

/// A user's save folder, and whether it is `DM_SAVE`: the first user's is, so its save stays where every earlier run had it. Another's is
/// `<DM_SAVE>_user_<uid>`, made by EnsureSaveData.
unsafe fn user_save(user: *const PnUid) -> (Vec<u8>, bool) {
    let mut out = [0u8; PATH_MAX];
    let root = c(&save_root());
    // SAFETY: null or the game's user, a C string, and the room given.
    let first =
        unsafe { dm_account_save_dir(user, root.as_ptr(), out.as_mut_ptr().cast(), out.len()) };
    let dir = CStr::from_bytes_until_nul(&out).unwrap_or_default();
    (dir.to_bytes().to_vec(), first != 0)
}

fn is_dir(path: &[u8]) -> bool {
    stat(path).is_ok_and(|e| e.is_dir)
}

/// The first user's save is there from the game's point of view: it is made at the mount.
unsafe fn user_save_exists(user: *const PnUid) -> bool {
    // SAFETY: the caller's.
    let (dir, first) = unsafe { user_save(user) };
    first || is_dir(&dir)
}

pub unsafe extern "C" fn ensure(user: *const PnUid) -> u32 {
    // SAFETY: the game's user.
    let (dir, first) = unsafe { user_save(user) };
    if !first && mkdir(&dir).is_ok() {
        log(format_args!(
            "fs save data of another user made: {}",
            show(&dir)
        ));
    }
    OK
}

fn program() -> u64 {
    PROFILE.get().map_or(0, |p| p.program)
}

/// Tears of the Kingdom asks for another application's save by its ID and would mount it read-only. The host keeps only this game's.
pub unsafe extern "C" fn exists_for(app: u64, user: *const PnUid) -> c_int {
    let app = if app == 0 { program() } else { app };
    // SAFETY: the game's user.
    let there = app == program() && unsafe { user_save_exists(user) };
    log(format_args!(
        "fs asks whether save data exists: program {app:016x} → {}",
        if app != program() {
            "another program, no"
        } else if there {
            "this game, yes"
        } else {
            "this game, not for this user yet"
        }
    ));
    c_int::from(there)
}

/// A game asks before it offers to make a save (Super Mario Bros. Wonder keeps one per user).
pub unsafe extern "C" fn exists_for_user(user: *const PnUid) -> u32 {
    // SAFETY: the game's user.
    let there = unsafe { user_save_exists(user) };
    log(format_args!(
        "fs asks whether save data exists (user): {}",
        if there { "yes" } else { "no" }
    ));
    u32::from(there)
}

pub unsafe extern "C" fn mount_read_only(name: *const c_char, app: u64, user: *const PnUid) -> u32 {
    // SAFETY: null or the game's string.
    let name = unsafe { mount_name(name) };
    let app = if app == 0 { program() } else { app };
    dm_thread_service_request();
    if app != program() {
        log(format_args!(
            "[RED] fs read-only mount of another program's save data {}: program {app:016x}, the host has none",
            show(name)
        ));
        return TARGET_NOT_FOUND;
    }
    // SAFETY: the game's user.
    let (dir, _) = unsafe { user_save(user) };
    if !is_dir(&dir) {
        return TARGET_NOT_FOUND;
    }
    let how = How {
        soft: true,
        ..How::READ_ONLY
    };
    mount(name, &dir, how)
}

const SAVE: How = How {
    read_only: false,
    save: true,
    ..How::READ_ONLY
};

pub unsafe extern "C" fn mount_user(name: *const c_char, user: *const PnUid) -> u32 {
    dm_thread_service_request();
    // SAFETY: as mount_user_save's.
    unsafe { mount_user_save(name, user) }
}

unsafe fn mount_user_save(name: *const c_char, user: *const PnUid) -> u32 {
    dm_thread_save_request();
    // SAFETY: the game's user.
    let (dir, first) = unsafe { user_save(user) };
    if first {
        from_cloud(&dir);
    } else {
        static SAID: Once = Once::new();
        SAID.call_once(|| {
            log(format_args!(
                "fs save data of another user: {} (save sync, DM_SAVE_SYNC, covers the first user's save only)",
                show(&dir)
            ));
        });
    }
    // SAFETY: null or the game's string.
    mount(unsafe { mount_name(name) }, &dir, SAVE)
}

/// Device save data, one save for the console: Animal Crossing: New Horizons keeps its island there and mounts no account save at all. The host has
/// one player, so it is the account save's folder. A game that mounts both has two saves, as on Horizon: `<DM_SAVE>_device` is a transaction of
/// its own. Mario Kart 8 Deluxe deletes CommonSave:/userdata.dat at boot (main+0x8b1910), which in one shared folder was the account save's
/// own, so every boot began a new save. Main's imports decide.
pub unsafe extern "C" fn mount_device(name: *const c_char) -> u32 {
    dm_thread_service_request();
    dm_thread_save_request();
    // SAFETY: a C string.
    if unsafe { dm_game_imports(c"_ZN2nn2fs13MountSaveData".as_ptr()) } == 0 {
        // SAFETY: the game's string and no user.
        return unsafe { mount_user(name, std::ptr::null()) };
    }
    let mut dir = save_root();
    from_cloud(&dir); // the cloud's save holds both, so it comes in at the first of the two mounts
    dir.extend_from_slice(b"_device");
    // SAFETY: null or the game's string.
    mount(unsafe { mount_name(name) }, cut(&dir, PATH_MAX), SAVE)
}

/// `DM_SAVE_SYNC`: the cloud's save comes in before the work folder is copied from the committed one.
fn from_cloud(dir: &[u8]) {
    let Some(title) = PROFILE.get().map(|p| p.title) else {
        return;
    };
    let folder = env_store::fs()
        .save_sync
        .map_or(std::ptr::null(), CStr::as_ptr);
    // SAFETY: C strings; the callbacks are copied.
    unsafe { sync::ss_mount_host(c(dir).as_ptr(), title.as_ptr(), folder, &CLOUD) };
}

unsafe extern "C" {
    // plat_android.c
    fn plat_device_model(out: *mut u8, n: usize);
    fn plat_sha256_init(state: *mut crate::save_sync::Sha);
    fn plat_sha256_update(state: *mut crate::save_sync::Sha, data: *const u8, n: usize);
    fn plat_sha256_final(out: *mut u8, state: *mut crate::save_sync::Sha);
}

const CLONE: Pair = plat_clone_tree;
static CLOUD: Platform = Platform {
    get: super::sys::plat_getxattr,
    set: super::sys::plat_setxattr,
    model: plat_device_model,
    init: plat_sha256_init,
    update: plat_sha256_update,
    finish: plat_sha256_final,
    clone_tree: CLONE,
    committed: clone_committed,
    recover: plat_swap_recover,
    swap: plat_rename_swap,
    fetch: None,
    store: None,
    stamp,
};

/// The time in the name of a backup, `2026-12-31 23.59.59`.
unsafe extern "C" fn stamp(out: *mut u8) {
    // SAFETY: the 32 bytes the caller gives, and the C library's own clock.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut time = std::mem::zeroed();
        if !libc::localtime_r(&now, &mut time).is_null() {
            libc::strftime(out.cast(), 32, c"%Y-%m-%d %H.%M.%S".as_ptr(), &time);
        }
    }
}
