// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The importer: the player's dumps (NSP, XCI, NSZ, XCZ) into a .nup the host reads, with the player's own keys; what a dump holds, its icon, the game code
//! alone for a game played from its dumps, and the shared fonts of a firmware. The app calls it through crates/android-pack-jni/src/importer.rs
//! (dev.peanuts.importer.Native), a computer through nximport_cli (crates/nx-romfs).
//!
//! The errors are what the player reads: the app's cards take the file's name and the case from their words (dev.peanuts.build.Compressed.failure).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

mod control;
pub mod disk;
mod exefs;
mod fonts;
mod icon;
pub mod ncz;
mod nup;
mod package;
mod resume;
mod tree;
pub mod verify;
mod zip;

pub use exefs::extract_exefs;
pub use fonts::firmware_fonts;
pub use package::{Request, Take, title_what, write_nup};

use crate::nx::container::{Container, open_file};
use crate::nx::keys::Keys;
use crate::nx::read_at::os_text;
use crate::nx::titles::{Title, TitleKind, titles_of};
use crate::nx::{Result, nx_err};
use ncz::Ncz;

/// Called with the step's name, the bytes done and of how many, once per MiB
pub type Progress<'a> = &'a mut dyn FnMut(&str, u64, u64);

/// The progress's unit
const STEP: u64 = 1 << 20;

static STOP: AtomicBool = AtomicBool::new(false);
static THREADS: AtomicUsize = AtomicUsize::new(0);
static KEYS: RwLock<Option<Arc<Keys>>> = RwLock::new(None);

/// Stop: a running import ends within about a second with "the import was stopped", its output and temporary files gone; from any thread. The flag is cleared
/// when that import returns, and by `false`, which a caller sets before an import, so a Stop meant for an earlier one does not stop it
pub fn cancel(on: bool) {
    STOP.store(on, Ordering::SeqCst);
}

fn stopped() -> Result<()> {
    if STOP.load(Ordering::SeqCst) {
        return Err(nx_err!("the import was stopped"));
    }
    Ok(())
}

/// The writer's reader threads; the .nup is the same whatever their number. 0: automatic, NXIMPORT_THREADS or the CPUs, at most 6
pub fn set_threads(n: usize) {
    THREADS.store(n, Ordering::Relaxed);
}

fn threads() -> usize {
    let n = match THREADS.load(Ordering::Relaxed) {
        0 => std::env::var("NXIMPORT_THREADS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0),
        n => n,
    };
    match n {
        0 => std::thread::available_parallelism().map_or(2, |n| n.get().min(6)),
        n => n.min(64),
    }
}

/// NX_DEBUG=1: what is checked, and every error, on stderr
pub fn debug() -> bool {
    std::env::var_os("NX_DEBUG")
        .is_some_and(|v| !v.is_empty() && !v.to_string_lossy().starts_with('0'))
}

/// Numbers a test makes smaller (feature `test-hooks`)
#[derive(Clone, Copy)]
pub enum Tune {
    /// The writer's slot
    Slot,
    /// How much is written between two entries in an import's log
    LogEvery,
}

#[cfg(feature = "test-hooks")]
pub static TUNED: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// What the last import found of an earlier one: its files, and the bytes of the next
#[cfg(feature = "test-hooks")]
pub static KEPT: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn tuned(_which: Tune, normal: u64) -> u64 {
    #[cfg(feature = "test-hooks")]
    match TUNED[_which as usize].load(Ordering::Relaxed) {
        0 => {}
        n => return n,
    }
    normal
}

/// Loads header_key, key_area_key_{application,ocean,system}_NN and titlekek_NN from a prod.keys, and a title.keys beside it. A file that lacks what every
/// import needs leaves no keys, one that cannot be opened those that were there
pub fn load_keys(prod_keys: &Path) -> Result<()> {
    let opened = Keys::load(prod_keys);
    if opened.is_ok() || std::fs::File::open(prod_keys).is_ok() {
        let mut now = KEYS.write().unwrap_or_else(|p| p.into_inner());
        *now = opened.as_ref().ok().cloned().map(Arc::new);
    }
    opened.map(|_| ())
}

/// The keys loaded last
pub fn keys() -> Result<Arc<Keys>> {
    let k = KEYS.read().unwrap_or_else(|p| p.into_inner());
    k.clone()
        .ok_or_else(|| nx_err!("keys not loaded (nximport_keys)"))
}

/// The keys a game's RomFS is read from its dumps with: DM_NX_KEYS names their file (loaded again when it names another one), else those loaded last
pub fn romfs_keys() -> Result<Arc<Keys>> {
    static FROM: Mutex<Option<PathBuf>> = Mutex::new(None);
    let Some(path) = std::env::var_os("DM_NX_KEYS").filter(|p| !p.is_empty()) else {
        return keys().map_err(|_| nx_err!("DM_NX_KEYS is not set and keys are not loaded"));
    };
    let path = PathBuf::from(path);
    let mut from = FROM.lock().unwrap_or_else(|p| p.into_inner());
    match keys() {
        Ok(k) if from.as_ref() == Some(&path) => Ok(k),
        _ => {
            *from = None;
            load_keys(&path)?;
            *from = Some(path);
            keys()
        }
    }
}

/// A title of a dump, as the library shows it
pub struct Info {
    pub title_id: u64,
    /// The base application's title id (its own for a base)
    pub app_id: u64,
    pub kind: TitleKind,
    /// An update's NCM version, e.g. 131072
    pub version: u32,
    /// From the control NACP (English, else the first language), UTF-8 as the dump has it; empty when there is none
    pub name: Vec<u8>,
    pub publisher: Vec<u8>,
    /// What the .nup will hold of it, about: its program and data NCAs' sizes
    pub size: u64,
    /// Of that, the bytes of solid NCZs: unpacked into a temporary file of this size while it imports
    pub unpack: u64,
    /// A base's or an update's program indices, bit n for program n: 1 for a game, more for a multi-program application
    pub programs: u32,
    /// The content metadata lists a data record for this title.
    pub has_data: bool,
}

fn newer_addon(candidate: &Title, held: &Title) -> bool {
    use crate::nx::selection_raw::addon_rank;
    candidate.kind == TitleKind::AddOn
        && candidate.app_id == held.app_id
        && candidate.title_id == held.title_id
        && addon_rank(candidate.data.as_bytes(), candidate.version)
            > addon_rank(held.data.as_bytes(), held.version)
}

/// A dump that is read from its start to its end
fn open_to_stream(path: &Path, keys: &Keys) -> Result<Container> {
    let f = open_file(path)?;
    f.will_stream();
    Container::from_reader(path.display().to_string(), Arc::new(f), keys)
}

/// The NCZ that holds content `id` when the NCA itself is not in the container. None: it is, or neither is
fn ncz_of(c: &Container, id: &str) -> Result<Option<Ncz>> {
    if id.is_empty() || c.find(&format!("{id}.nca")).is_some() {
        return Ok(None);
    }
    c.find(&format!("{id}.ncz"))
        .map(|e| Ncz::open(c, e))
        .transpose()
}

/// Every title of an NSP or XCI, which can hold a base, updates and add-ons
pub fn probe(path: &Path, program: u8) -> Result<Vec<Info>> {
    let keys = keys()?;
    let c = open_to_stream(path, &keys)?;
    let titles = titles_of(&c, &keys, program, &mut 0)?;
    let info = |t: Title| {
        let labels = control::labels(&c, &t, &keys);
        // the content NCAs that are solid NCZs are unpacked first; a broken one: the import says why
        let solid = |id: &str| match ncz_of(&c, id) {
            Ok(Some(z)) if z.is_solid() => z.body(),
            _ => 0,
        };
        Info {
            title_id: t.title_id,
            app_id: t.app_id,
            kind: t.kind,
            version: t.version,
            name: labels.name,
            publisher: labels.publisher,
            size: t.program_is.size + t.data_is.size,
            unpack: solid(&t.program) + solid(&t.data),
            programs: t.programs,
            has_data: !t.data.is_empty(),
        }
    };
    Ok(titles.into_iter().map(info).collect())
}

/// Title `title_id`'s icon (None: the first title's that has one) into a PNG file
pub fn icon(path: &Path, title_id: Option<&str>, program: u8, png: &Path) -> Result<()> {
    let keys = keys()?;
    let id = title_id
        .filter(|s| !s.is_empty())
        .map(|s| parse_title_id(s).ok_or_else(|| nx_err!("bad title id {s}")))
        .transpose()?;
    let c = open_to_stream(path, &keys)?;
    let titles = titles_of(&c, &keys, program, &mut 0)?;
    control::icon(&c, &titles, id, &keys, png)
}

/// 16 hex digits
fn parse_title_id(s: &str) -> Option<u64> {
    let hex = s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| u64::from_str_radix(s, 16).ok()).flatten()
}

/// Where an import unpacks solid NCZs: NXIMPORT_TMPDIR (which stays), else a hidden folder beside the .nup, gone again at the end
struct TmpDir {
    path: PathBuf,
    ours: bool,
}

impl TmpDir {
    fn beside(nup: &Path) -> Self {
        if let Some(p) = std::env::var_os("NXIMPORT_TMPDIR").filter(|p| !p.is_empty()) {
            return Self {
                path: p.into(),
                ours: false,
            };
        }
        let mut name = std::ffi::OsString::from(".");
        name.push(nup.file_name().unwrap_or_default());
        name.push(".unpack");
        Self {
            path: nup.with_file_name(name),
            ours: true,
        }
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        if self.ours {
            let _ = std::fs::remove_dir(&self.path); // when empty
        }
    }
}

/// Every file of a .nup as "<package>/<exefs|romfs>/<path>", its size, its place and codec, its tables checked on the way. false from `each` ends the list
pub fn nup_files(
    nup: &Path,
    mut each: impl FnMut(&str, u64, u64, u8) -> bool,
) -> std::result::Result<(), crate::ArchiveError> {
    use crate::{NupNode, NupPackageKind, NupReader};
    let f = std::io::BufReader::new(std::fs::File::open(nup)?);
    let mut r = NupReader::open_with_max_toc(f, 1 << 31)?;
    let games = |k: NupPackageKind| matches!(k, NupPackageKind::Base | NupPackageKind::Update);
    // another program's packages are program/<n>/base and program/<n>/update/<version> (peanuts-docs/development/android/NUP.md, Programs); the file's own
    // program, the lowest among its base and update packages, keeps base and update/<version> (a .nup of one program alone reads as a game)
    let packages = r.packages().to_vec();
    let programs = packages.iter().filter(|p| games(p.kind));
    let own = programs.map(|p| p.title_id & 0xF).min().unwrap_or(0);
    for p in packages {
        let program = p.title_id & 0xF;
        let pre = if games(p.kind) && program != own {
            format!("program/{program}/")
        } else {
            String::new()
        };
        let name = match p.kind {
            NupPackageKind::Base => format!("{pre}base"),
            NupPackageKind::Update => format!("{pre}update/{}", p.version),
            _ => format!("addon/{:016x}", p.title_id),
        };
        let mut open = vec![(name, r.list_dir_nodes(p.root_dir)?.into_iter())];
        while let Some((path, nodes)) = open.last_mut() {
            match nodes.next() {
                None => drop(open.pop()),
                Some(NupNode::Dir(d)) => {
                    let path = format!("{path}/{}", d.name);
                    open.push((path, r.list_dir_nodes(d.id)?.into_iter()));
                }
                Some(NupNode::File(f)) => {
                    let path = format!("{path}/{}", f.name);
                    if !each(&path, f.size, f.extent_offset, f.codec as u8) {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

/// A raw (codec 0) file of a .nup, by its path as `nup_files` lists it, into a file of its own
pub fn nup_extract(nup: &Path, path: &str, out: &Path) -> Result<()> {
    let mut at = None;
    nup_files(nup, |p, size, off, codec| {
        if p == path {
            at = Some((size, off, codec));
        }
        at.is_none()
    })
    .map_err(|e| nx_err!("{}: {e}", nup.display()))?;
    let (size, off, codec) = at.ok_or_else(|| nx_err!("{}: no entry {path}", nup.display()))?;
    if codec != 0 {
        return Err(nx_err!(
            "{path} is compressed (codec {codec}): not extracted"
        ));
    }
    let copy = || -> std::io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(nup)?;
        f.seek(SeekFrom::Start(off))?;
        std::io::copy(&mut f.take(size), &mut std::fs::File::create(out)?).map(drop)
    };
    copy().map_err(|e| nx_err!("cannot extract {path}: {}", os_text(&e)))
}
