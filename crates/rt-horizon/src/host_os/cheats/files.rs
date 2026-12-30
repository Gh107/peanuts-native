// SPDX-License-Identifier: GPL-3.0-only
//! The cheats folder: which file is this build's, and what is kept beside it. `<build>.enabled` has the cheats that are on, a key a line,
//! `<build>.values` a "key<TAB>value" line per cheat with a value of the player's.

use super::{ACTIVE, Cheat, Engine, State, memory, tick};
use crate::cheat_file::{
    PnCheatBuild, PnCheatFile, PnCheatMetaHead, build_of, meta_head, type_width,
};
use rt_config::log::log;
use std::ffi::{CStr, CString, OsStr, c_char, c_void};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// A larger file is no cheat file.
const FILE_MAX: u64 = 4 << 20;
/// The `.txt` files looked at in the cheats folder and its Atmosphère tree.
const CANDIDATES: usize = 64;
/// The other builds the log names.
const OTHERS: usize = 24;

fn errno(e: &io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

/// The folder's flag files carry the game's title ID: one cheats folder may serve several games (an SD card's tree).
pub fn flag(folder: &Path, what: &str, title: &str) -> PathBuf {
    folder.join(format!(".cheats-{what}-{title}"))
}

// ---------- The files queue ----------
// `<build>.enabled` is written from one serial queue, never on the thread that asked: a "set" cheat fires inside a pass on the presenting thread, where an open on the cheats
// folder (a slow or external volume) would hold the frame. It is made ready under the lock and written in the order it was asked. The queue's
// jobs take no lock of this module.

unsafe extern "C" {
    // plat_android.c
    fn plat_queue_create(name: *const c_char) -> *mut c_void;
    fn plat_queue_async(
        queue: *mut c_void,
        job: unsafe extern "C" fn(*mut c_void),
        context: *mut c_void,
    );
    fn plat_queue_drain(queue: *mut c_void);
}

fn queue() -> *mut c_void {
    static QUEUE: OnceLock<usize> = OnceLock::new();
    // SAFETY: a name.
    let make =
        || unsafe { plat_queue_create(c"nxnative.cheats.files".as_ptr()) }.expose_provenance();
    std::ptr::with_exposed_provenance_mut(*QUEUE.get_or_init(make))
}

/// Waits for everything queued.
pub fn drain() {
    // SAFETY: the queue.
    unsafe { plat_queue_drain(queue()) };
}

struct States {
    path: PathBuf,
    text: Vec<u8>,
}

/// Written to a temporary beside it and renamed over the old file: an exit in the middle would leave the saved toggles empty.
unsafe extern "C" fn write_states(job: *mut c_void) {
    // SAFETY: the box save_states queued, once.
    let States { path, text } = *unsafe { Box::from_raw(job.cast::<States>()) };
    let mut new = path.clone().into_os_string();
    new.push(".tmp");
    let new = PathBuf::from(new);
    let cannot = |e| {
        log(format_args!(
            "cheats: cannot write {} (errno {})",
            new.display(),
            errno(&e)
        ))
    };
    let mut file = match fs::File::create(&new) {
        Ok(file) => file,
        Err(e) => return cannot(e),
    };
    if let Err(e) = file
        .write_all(&text)
        .and_then(|()| crate::save_sync::close(file))
    {
        cannot(e);
    } else if let Err(e) = fs::rename(&new, &path) {
        log(format_args!(
            "cheats: cannot rename {} over {} (errno {})",
            new.display(),
            path.display(),
            errno(&e)
        ));
    } else {
        return;
    }
    let _ = fs::remove_file(&new);
}

// ---------- Values ----------

/// The value `text` names in the cheat's type and within its bounds, as the bits of its program words. `None`: unparsable, out of bounds or too wide.
fn value(state: &State, text: &[u8]) -> Option<(usize, u64)> {
    let width = type_width(&state.kind);
    if state.value.is_empty() || width == 0 || text.is_empty() {
        return None;
    }
    let kind = state.kind[0];
    if !matches!(kind, b'f' | b's') && text.contains(&b'-') {
        return None;
    }
    // 16 for a "0x" prefix (after an optional sign), else 10 ("010" is ten, as scripts/cheat_anchor.py reads it, never C's octal)
    let digits = text.trim_ascii_start();
    let digits = digits
        .strip_prefix(b"-")
        .or(digits.strip_prefix(b"+"))
        .unwrap_or(digits);
    let base = if digits.starts_with(b"0x") || digits.starts_with(b"0X") {
        16
    } else {
        10
    };
    let text = CString::new(text).ok()?;
    let mut end = null_mut();
    let bits = 8 * width as u32;
    // SAFETY: a C string, and its end; the thread's errno.
    let (raw, shown, ended) = unsafe {
        *crate::romfs_image::errno_ptr() = 0;
        let (raw, shown) = match kind {
            b'f' => {
                let v = libc::strtod(text.as_ptr(), &mut end);
                (
                    if width == 4 {
                        (v as f32).to_bits().into()
                    } else {
                        v.to_bits()
                    },
                    v,
                )
            }
            b's' => {
                let v = libc::strtoll(text.as_ptr(), &mut end, base);
                if width < 8 && !(-(1 << (bits - 1))..1 << (bits - 1)).contains(&v) {
                    return None;
                }
                (v as u64 & u64::MAX >> (64 - bits), v as f64)
            }
            _ => {
                let v = libc::strtoull(text.as_ptr(), &mut end, base);
                if width < 8 && v > u64::MAX >> (64 - bits) {
                    return None;
                }
                (v, v as f64)
            }
        };
        let after = *end as u8;
        let whole = !std::ptr::eq(end, text.as_ptr())
            && (after == 0 || after == 0x0b || after.is_ascii_whitespace());
        (raw, shown, whole && *crate::romfs_image::errno_ptr() == 0)
    };
    let outside = state.min.is_some_and(|m| shown < m) || state.max.is_some_and(|m| shown > m);
    (ended && !outside).then_some((width, raw))
}

impl Cheat {
    /// The program words that hold the value are rewritten.
    fn set_value(&mut self, text: &[u8]) {
        let Some((width, raw)) = value(&self.state, text) else {
            return;
        };
        if width == 8 {
            for pair in self.state.value.chunks_exact(2) {
                self.words[pair[0]] = (raw >> 32) as u32;
                self.words[pair[1]] = raw as u32;
            }
        } else {
            for &word in &self.state.value {
                self.words[word] = raw as u32;
            }
        }
    }
}

// ---------- Loading ----------

/// A whole file, `None` when it cannot be read or is larger than any cheat file.
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    fs::File::open(path)?
        .take(FILE_MAX + 1)
        .read_to_end(&mut text)?;
    if text.len() as u64 > FILE_MAX {
        log(format_args!(
            "[RED] cheats: {} is larger than {FILE_MAX} bytes: not a cheat file",
            path.display()
        ));
        return Err(io::Error::from_raw_os_error(libc::EFBIG));
    }
    Ok(text)
}

/// The first line of `text` without its end, when there is something in it.
fn line(text: &[u8]) -> Option<&[u8]> {
    text.split(|&c| c == b'\r' || c == b'\n')
        .find(|l| !l.is_empty())
}

/// The meta file beside a cheat file (scripts/cheat_anchor.py).
fn meta_path(txt: &Path) -> PathBuf {
    txt.with_extension("meta.tsv")
}

fn source(head: &PnCheatMetaHead) -> &[u8] {
    // SAFETY: the field ends with a 0.
    unsafe { CStr::from_ptr(head.source.as_ptr()) }.to_bytes()
}

impl Engine {
    fn beside(&self, ending: &str) -> PathBuf {
        self.folder.join(format!("{}.{ending}", self.build))
    }

    /// Masters are always on, labels never run, and a "set" cheat or a pending restore runs one pass only, so none of them is saved.
    pub fn save_states(&self) {
        if self.build.is_empty() || self.folder.as_os_str().is_empty() {
            return;
        }
        let mut text = Vec::new();
        for state in self
            .cheats
            .iter()
            .map(|c| &c.state)
            .filter(|s| s.policy().save)
        {
            text.extend(state.key());
            text.push(b'\n');
        }
        let job = Box::new(States {
            path: self.beside("enabled"),
            text,
        });
        // SAFETY: the queue, and a box write_states takes.
        unsafe { plat_queue_async(queue(), write_states, Box::into_raw(job).cast()) };
    }

    /// Turns on the cheats a states file names, key for key; a line that is no key ("X" written by an older version for every entry of that name) turns on the next
    /// entry of that name that is still off, so such a file keeps all its duplicates on. False when it cannot be read.
    fn read_states(&mut self, path: &Path) -> bool {
        let Ok(text) = fs::read(path) else {
            return false;
        };
        for wanted in text.split(|&c| c == b'\n').filter_map(line) {
            let free = |s: &State| !s.master && !s.label && !s.on;
            let by_key = self
                .cheats
                .iter()
                .position(|c| free(&c.state) && c.state.key() == wanted);
            let named = || {
                self.cheats
                    .iter()
                    .position(|c| free(&c.state) && c.state.name == wanted)
            };
            if let Some(at) = by_key.or_else(named) {
                self.cheats[at].state.on = true;
            }
        }
        true
    }

    /// The newest `<BID>.enabled` of the folder other than this build's whose build was compiled from the same source: a compiled file of a new build takes its toggles,
    /// the same cheats by name, and never those of another game or another source sharing the folder.
    fn newest_other_states(&self, from: &[u8]) -> Option<PathBuf> {
        let mut newest = None;
        for entry in fs::read_dir(&self.folder).ok()?.flatten() {
            let name = entry.file_name();
            let name = name.as_bytes();
            if name.len() != 24
                || !name[16..].eq_ignore_ascii_case(b".enabled")
                || name[..16].eq_ignore_ascii_case(self.build.as_bytes())
                || from.is_empty()
            {
                continue;
            }
            let meta = self
                .folder
                .join(OsStr::from_bytes(&[&name[..16], b".meta.tsv"].concat()));
            let text = read_file(&meta).unwrap_or_default();
            if source(&meta_head(&text, self.build.as_bytes())) != from {
                continue;
            }
            if let Ok(at) = fs::metadata(entry.path()).map(|m| m.mtime())
                && at >= newest.as_ref().map_or(0, |(best, _)| *best)
            {
                newest = Some((at, entry.path()));
            }
        }
        newest.map(|(_, path)| path)
    }

    /// The saved states, then `DM_CHEATS_ON`'s names, in any case. Neither touches a master or a label. `from`: the source the file was compiled from.
    fn load_states(&mut self, from: Option<&[u8]>) {
        drain(); // a save still queued lands before it is read back
        if !self.read_states(&self.beside("enabled"))
            && let Some(other) = from.and_then(|from| self.newest_other_states(from))
        {
            self.read_states(&other);
        }
        for state in self.cheats.iter_mut().map(|c| &mut c.state) {
            if !state.master
                && !state.label
                && self
                    .wanted
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case(&state.name))
            {
                state.on = true;
            }
        }
    }

    /// A value that no longer fits its bounds keeps the file's own.
    fn load_values(&mut self) {
        let Ok(text) = fs::read(self.beside("values")) else {
            return;
        };
        for l in text.split(|&c| c == b'\n') {
            let Some(tab) = l.iter().position(|&c| c == b'\t') else {
                continue;
            };
            let same = |c: &&mut Cheat| c.state.key() == l[..tab];
            if let Some(value) = line(&l[tab + 1..])
                && let Some(cheat) = self.cheats.iter_mut().find(same)
            {
                cheat.set_value(value);
            }
        }
    }

    /// The `.txt` files of the flat folder and of the Atmosphère tree under it, with the folder itself as the "atmosphere" half too.
    fn candidates(&self) -> Vec<PathBuf> {
        let tree = |top: &str| {
            self.folder
                .join(format!("{top}contents/{}/cheats", self.title))
        };
        let mut found = Vec::new();
        if self.folder.as_os_str().is_empty() {
            return found;
        }
        for folder in [self.folder.clone(), tree("atmosphere/"), tree("")] {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let name = name.as_bytes();
                if name.len() >= 5
                    && name[name.len() - 4..].eq_ignore_ascii_case(b".txt")
                    && found.len() < CANDIDATES
                {
                    found.push(entry.path());
                }
            }
        }
        found
    }

    /// Picks the file, reads it with its meta file and its values, and restores the states. At the start and at a reload, where the master switch stays as it is.
    pub fn load(&mut self) {
        self.code.note(&self.cheats);
        self.cheats.clear();
        self.path = None;
        self.vm.statics.fill(0); // the reference clears its static registers when it loads cheats
        ACTIVE.store(false, SeqCst);
        let found = self.candidates();
        if self.build.is_empty() {
            log(format_args!(
                "[RED] cheats: the main NSO has no build ID, so no file can be picked from {}",
                self.folder.display()
            ));
            return;
        }
        // The first file of this build wins (the flat folder, then the Atmosphère tree)
        let build = |p: &PathBuf| {
            build_of(
                p.file_name().unwrap_or_default().as_bytes(),
                self.build.as_bytes(),
            )
        };
        let mut pick = found.iter().find(|p| build(p) == PnCheatBuild::Current);
        let named = found.iter().filter(|p| build(p) != PnCheatBuild::Invalid);
        let other = pick.is_none() && self.any_build && named.clone().count() == 1; // never a readme.txt beside it
        if other {
            pick = named.clone().next_back();
        }
        let Some(path) = pick.cloned() else {
            log(format_args!(
                "cheats: {}: no file for build {}",
                self.folder.display(),
                self.build
            ));
            self.log_others(named);
            return;
        };
        log_no_alias();
        memory::load_changed(self.main);
        let from = self.read(&path);
        self.path = Some(path);
        self.load_values();
        self.load_states(from.as_deref());
        let (mut on, mut bad, mut masters, mut labels) = (0, 0, 0, 0);
        for state in self.cheats.iter().map(|c| &c.state) {
            if state.label {
                labels += 1;
                continue;
            }
            masters += usize::from(state.master);
            bad += usize::from(state.broken);
            on += usize::from(!state.broken && !state.master && state.on);
        }
        let path = self.path.as_deref().unwrap_or(Path::new("")).display();
        if other {
            log(format_args!(
                "[RED] cheats: no file for build {}, loading {path} of another build on DM_CHEATS_ANY_BUILD: its addresses may be wrong",
                self.build
            ));
        }
        let cheats = self.cheats.len() - labels;
        log(format_args!(
            "cheats: {path}: build {}: {cheats} cheats ({masters} master, {on} on, {bad} broken, {} runnable){}",
            self.build,
            cheats - bad,
            if from.is_some() {
                ", with its meta file"
            } else {
                ""
            }
        ));
        ACTIVE.store(cheats > 0, SeqCst);
        if cheats > 0 {
            self.start_ticking();
        }
    }

    /// The cheats of a file, and the source its meta file was compiled from when it has one.
    fn read(&mut self, path: &Path) -> Option<Vec<u8>> {
        let text = match read_file(path) {
            Ok(text) => text,
            Err(e) => {
                log(format_args!(
                    "[RED] cheats: cannot read {} (errno {})",
                    path.display(),
                    errno(&e)
                ));
                return None;
            }
        };
        let meta = read_file(&meta_path(path)).ok();
        let build = self.build.as_bytes();
        let file = PnCheatFile::read(&text, path.as_os_str().as_bytes(), meta.as_deref(), build);
        for l in file.lines() {
            log(format_args!("{}", l.to_string_lossy()));
        }
        self.cheats = file
            .entries()
            .map(|(entry, words)| Cheat {
                words: words.to_vec(),
                state: State::new(&entry),
            })
            .collect();
        meta.map(|m| source(&meta_head(&m, build)).to_vec())
    }

    fn log_others<'a>(&self, named: impl Iterator<Item = &'a PathBuf>) {
        let mut others: Vec<Vec<u8>> = Vec::new();
        for path in named {
            let build = &path.file_name().unwrap_or_default().as_bytes()[..16];
            if others.len() < OTHERS && !others.iter().any(|o| o.eq_ignore_ascii_case(build)) {
                others.push(build.to_vec());
            }
        }
        if !others.is_empty() && super::debug() {
            log(format_args!(
                "cheats: {}: {} .txt of other builds in the folder: {}",
                self.folder.display(),
                others.len(),
                String::from_utf8_lossy(&others.join(&b' '))
            ));
        }
    }

    /// The thread of the ~60 Hz passes, with the first file that has a cheat in it, never for a game without one: a run without cheats keeps no thread waking 60 times
    /// a second. It runs from then on.
    fn start_ticking(&mut self) {
        if std::mem::replace(&mut self.ticking, true) {
            return;
        }
        if let Err(e) = std::thread::Builder::new().spawn(tick) {
            log(format_args!(
                "[RED] cheats: cannot start the ~60 Hz apply thread (errno {}), only presents apply",
                errno(&e)
            ));
        }
    }
}

fn log_no_alias() {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, SeqCst) {
        log(format_args!(
            "cheats: main's code is written with the game's threads stopped (no alias of main on Android)"
        ));
    }
}
