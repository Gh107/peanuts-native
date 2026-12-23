// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The shader libraries a run plays: the game's and those its mods bring, chosen once, and which of their shaders this
//! device cannot run.
//!
//! The game's is `<pack folder>/shaders/v-<version>/dmsh_vk.lib`, or the file `DM_VK_SHLIB` names. One whose chain,
//! Vulkan chain or game is not this host's is refused: the game runs on with no draws. While this version's library is
//! not in the pack yet (the app's delta update makes it, peanuts-docs/development/android/SHADERS.md#delta-updates),
//! another version of the pack that this host reads the same is played instead, and the new one from the next start.
//!
//! `DM_VK_SHLIB_MODS` names libraries of the shaders a mod's files hold that the game's library lacks (SHADERS.md
//! "Shaders a mod brings"; engine/peanuts/mods/mod_shaders.py): checked as the game's is, taken only when the replay reads
//! them as it reads the game's, and searched after it in their order.

use crate::dyn_handles::prove;
use crate::module::host::doubled;
use crate::module::library::*;
use crate::module::{Maker, maker};
use crate::shader_library::{View, pn_shlib_find, pn_shlib_hash, pn_shlib_prefer};
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::catch_unwind;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::UNIX_EPOCH;

/// Mod libraries read at most.
const MODS: usize = 8;

/// Where the libraries are and what they must be made with (engine/gfx/nvn/dmsh_chain.h, dmsh_chain_vk.h,
/// vka_abi_compat.h).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPlayedSource {
    /// The pack folder; `DM_VK_SHLIB` and `DM_VK_SHLIB_MODS`, null or empty when unset.
    pub folder: *const c_char,
    pub file: *const c_char,
    pub mods: *const c_char,
    pub chain: *const c_char,
    pub vk_chain: *const c_char,
    pub abi: *const c_char,
    pub game: *const c_char,
    /// What a library of an older ABI does otherwise, -1: it is not one this host plays.
    pub compat: Option<unsafe extern "C" fn(abi: *const c_char) -> i32>,
    /// `minStorageBufferOffsetAlignment`
    pub buffer_align: u64,
}

/// The libraries of the run.
pub struct Played {
    game: &'static View,
    mods: Vec<&'static View>,
    path: CString,
    /// Shaders with dynamic texture handle arrays proven to read c2's tables, and those not.
    proven: AtomicU32,
    unproven: AtomicU32,
}

// SAFETY: the views' images are mapped read-only for the process.
unsafe impl Send for Played {}
// SAFETY: as above.
unsafe impl Sync for Played {}

static PLAYED: OnceLock<Option<Played>> = OnceLock::new();

/// The libraries, once [`pn_played_open`] took one.
pub fn played() -> Option<&'static Played> {
    PLAYED.get()?.as_ref()
}

/// A string of the host, "" for null.
unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        // SAFETY: NUL-terminated per contract.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// What a library must match: everything (another ABI only by the compatibility table), or the game alone.
#[derive(Clone, Copy, PartialEq)]
enum Match {
    Host,
    Game,
}

#[cfg(unix)]
mod files {
    use super::*;
    use crate::shader_library::{vka_shlib_candidate_abi, vka_shlib_close, vka_shlib_open_abi};

    fn told(why: &[c_char; 256]) -> String {
        // SAFETY: zeroed at first, terminated by the reader.
        unsafe { CStr::from_ptr(why.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn open(path: &str, s: &PnPlayedSource, m: Match) -> Result<View, String> {
        let (mut view, mut why) = (View::default(), [0; 256]);
        let name = CString::new(path).map_err(|_| "a NUL in its path".to_string())?;
        let asked = |p| {
            if m == Match::Host {
                p
            } else {
                std::ptr::null()
            }
        };
        // SAFETY: terminated strings, a writable view and text.
        let ok = unsafe {
            vka_shlib_open_abi(
                &mut view,
                name.as_ptr(),
                asked(s.chain),
                asked(s.vk_chain),
                s.game,
                asked(s.abi),
                why.as_mut_ptr(),
                why.len(),
                s.abi,
                s.compat,
            )
        };
        if ok != 0 { Ok(view) } else { Err(told(&why)) }
    }

    /// 0 this host's own, 1 its ABI, 2 a compatible older one, 3 without an ABI.
    pub fn candidate(path: &str, s: &PnPlayedSource) -> Result<i32, String> {
        let mut why = [0; 256];
        let name = CString::new(path).map_err(|_| "a NUL in its path".to_string())?;
        // SAFETY: terminated strings, a writable text.
        let mode = unsafe {
            vka_shlib_candidate_abi(
                name.as_ptr(),
                s.chain,
                s.vk_chain,
                s.game,
                why.as_mut_ptr(),
                why.len(),
                s.abi,
                s.compat,
            )
        };
        if mode < 0 { Err(told(&why)) } else { Ok(mode) }
    }

    pub fn close(mut view: View) {
        // SAFETY: a view of `open`, of which nothing was borrowed.
        unsafe { vka_shlib_close(&mut view) };
    }
}

/// Libraries are mapped files, which only the replay's systems have.
#[cfg(not(unix))]
mod files {
    use super::*;

    pub fn open(_: &str, _: &PnPlayedSource, _: Match) -> Result<View, String> {
        Err("no mapped files here".into())
    }

    pub fn candidate(_: &str, _: &PnPlayedSource) -> Result<i32, String> {
        Err("no mapped files here".into())
    }

    pub fn close(_: View) {}
}

impl View {
    /// The checked header.
    fn head(&self) -> &[u8; 128] {
        // SAFETY: checked at open.
        unsafe { &*self.header.cast() }
    }

    fn field(&self, at: usize) -> String {
        let f = self.head()[at..at + 16].split(|b| *b == 0).next();
        String::from_utf8_lossy(f.unwrap_or_default()).into_owned()
    }

    fn version(&self) -> String {
        self.field(24)
    }

    fn u32(&self, at: usize) -> u32 {
        let h = self.head();
        u32::from_le_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]])
    }

    fn u16(&self, at: usize) -> u32 {
        let h = self.head();
        u16::from_le_bytes([h[at], h[at + 1]]).into()
    }

    fn entries(&self) -> u32 {
        self.u32(72)
    }

    /// Lanes its subgroup shaders were built for, and the storage buffer alignment; 0 in an older library.
    fn answers(&self) -> (u32, u32) {
        (self.u16(112), self.u16(114))
    }

    pub fn find(&self, key: u64) -> Option<&Entry> {
        // SAFETY: the checked entry table.
        unsafe {
            pn_shlib_find(self.entries, self.entries(), key)
                .cast::<Entry>()
                .as_ref()
        }
    }

    /// An entry's content, whatever library it is in.
    pub fn hash(&self, e: &Entry) -> u64 {
        // SAFETY: an entry of this checked library.
        unsafe {
            pn_shlib_hash(
                std::ptr::from_ref(e).cast(),
                self.bindings,
                self.modules,
                self.blob,
            )
        }
    }

    fn megabytes(&self) -> f64 {
        self.size as f64 / 1e6
    }
}

/// Another version of the pack to play while this host's is not there: the newest this host reads the same, else the
/// newest of a compatible older ABI, else the newest made before libraries named one.
fn stand_in(m: &Maker, s: &PnPlayedSource, shaders: &str, own: &str) -> Option<(String, i32)> {
    let (mut best, mut mode, mut time) = (None, 4, 0);
    for entry in std::fs::read_dir(shaders).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("v-") {
            continue;
        }
        let path = format!("{shaders}/{name}/dmsh_vk.lib");
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if path == own {
            continue;
        }
        let made = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let made = made.map_or(0, |t| t.as_secs() as i64);
        match files::candidate(&path, s) {
            Err(why) => m
                .host
                .log(&format!("shader library {path} not usable here: {why}")),
            Ok(c) if pn_shlib_prefer(c, made, mode, time) => {
                (best, mode, time) = (Some(path), c, made);
            }
            Ok(_) => {}
        }
    }
    best.map(|b| (b, mode))
}

/// The game's library and its file, or `None` with a line that says why nothing is drawn.
fn choose(m: &Maker, s: &PnPlayedSource) -> Option<(View, String)> {
    // SAFETY: the host's strings.
    let (named, folder, version, abi) =
        unsafe { (text(s.file), text(s.folder), text(s.vk_chain), text(s.abi)) };
    let folder = if folder.is_empty() {
        ".".into()
    } else {
        folder
    };
    let shaders = format!("{folder}/shaders");
    let path = if named.is_empty() {
        format!("{shaders}/v-{version}/dmsh_vk.lib")
    } else {
        named.clone()
    };
    let own = if std::fs::File::open(&path).is_ok() {
        files::open(&path, s, Match::Host)
    } else {
        Err("missing".into())
    };
    let why = match own {
        Ok(view) => return Some((view, path)),
        Err(why) => why,
    };
    if !named.is_empty() {
        m.host.red(&format!(
            "shader library {path} refused: {why}; nothing is drawn"
        ));
        return None;
    }
    let other = stand_in(m, s, &shaders, &path);
    let state = format!("shader library {path}: this host's version {version} is {why}");
    if let Some((best, mode)) = &other {
        if *mode < 3
            && let Ok(view) = files::open(best, s, Match::Host)
        {
            let v = view.version();
            m.host.log(&if view.by_abi == 2 {
                format!(
                    "{state} (the app's shader update makes it); playing version {v}, of the older ABI {} that this host's {abi} still plays (vka_abi_compat.h: differences {})",
                    String::from_utf8_lossy(&view.head()[116..128]),
                    crate::module::hex(view.differs.into())
                )
            } else {
                format!("{state} (the app's shader update makes it); playing version {v}, the same ABI {abi}")
            });
            return Some((view, best.clone()));
        }
        if *mode == 3
            && let Ok(view) = files::open(best, s, Match::Game)
        {
            m.host.red(&format!(
                "{state}; playing version {}, made before versioned shader updates (no ABI in its header, this host's is {abi}): it may draw wrong. Update the shaders once in the app; later updates are then partial",
                view.version()
            ));
            return Some((view, best.clone()));
        }
    }
    m.host.red(&format!(
        "no shader library at {path} (the pack's shaders/v-{version}: {why}) and none of another version with this host's ABI {abi}: nothing is drawn"
    ));
    None
}

fn mods(m: &Maker, s: &PnPlayedSource, game: &View) -> Vec<&'static View> {
    let mut taken: Vec<&'static View> = Vec::new();
    // SAFETY: the host's string.
    let list = unsafe { text(s.mods) };
    for p in list.split(':').filter(|p| !p.is_empty()) {
        if taken.len() == MODS {
            m.host.red(&format!(
                "mod shader library {p} left out: only {MODS} are read"
            ));
            continue;
        }
        let view = match files::open(p, s, Match::Host) {
            Ok(view) => view,
            Err(why) => {
                m.host.red(&format!(
                    "mod shader library {p} refused: {why}; the mod's own shaders are not drawn"
                ));
                continue;
            }
        };
        let (mine, games) = (view.answers(), game.answers());
        if view.differs != game.differs || mine != games {
            m.host.red(&format!(
                "mod shader library {p} refused: made for other translator answers or another ABI than the game's library (subgroups {} / {}, storage buffers {} / {}); the mod's own shaders are not drawn",
                mine.0, games.0, mine.1, games.1
            ));
            files::close(view);
            continue;
        }
        m.host.log(&format!(
            "mod shader library {p}: {} shaders, {:.1} MB, searched after the game's",
            view.entries(),
            view.megabytes()
        ));
        taken.push(Box::leak(Box::new(view))); // played as long as the process
    }
    taken
}

fn open(m: &Maker, s: &PnPlayedSource) -> Option<Played> {
    let (view, path) = choose(m, s)?;
    // The translator's answers in the header against this device: storage buffers are bound rounded down to the library's
    // alignment, which the device's must divide (SHADERS.md "Translator answers")
    let (lanes, align) = view.answers();
    let lanes = if lanes == 0 { 32 } else { lanes };
    m.library(lanes);
    if align != 0 && u64::from(align) % s.buffer_align.max(1) != 0 {
        m.host.red(&format!(
            "shader library {path} refused: built for storage buffers at {align}-byte boundaries, the device needs {}; nothing is drawn",
            s.buffer_align
        ));
        files::close(view);
        return None;
    }
    // SAFETY: the host's strings.
    let (chain, vk_chain) = unsafe { (text(s.chain), text(s.vk_chain)) };
    m.host.log(&format!(
        "shader library {path}: {} shaders, {} modules, {:.1} MB (chain {chain}, Vulkan chain {vk_chain}, inputs {}; {lanes}-lane subgroups, storage buffers at {})",
        view.entries(),
        view.u32(88),
        view.megabytes(),
        view.field(56),
        align.max(1)
    ));
    let mods = mods(m, s, &view);
    Some(Played {
        game: Box::leak(Box::new(view)), // played as long as the process
        mods,
        path: CString::new(path).unwrap_or_default(),
        proven: AtomicU32::new(0),
        unproven: AtomicU32::new(0),
    })
}

impl Played {
    /// The entry of `key` and its library: the game's, else the first mod's that has it.
    pub fn find(&self, key: u64) -> Option<(&'static View, &'static Entry)> {
        std::iter::once(self.game)
            .chain(self.mods.iter().copied())
            .find_map(|l| Some((l, l.find(key)?)))
    }
}

/// The fallback arrays of dynamic texture handles run only when their handles come from c2's tables ([`prove`]).
/// `DM_VK_TEX_DYN`: unset = the proof, 1 = load every such shader without it, 0 = refuse every one.
fn handles(m: &Maker, lib: &View, e: &Entry, records: &[Bind]) -> Option<String> {
    let dynamic = |b: &&Bind| b.kind == TEX_DYN || b.kind == SAMP_DYN;
    let arrays: Vec<u32> = records
        .iter()
        .filter(dynamic)
        .take(16)
        .map(|b| b.binding.into())
        .collect();
    if arrays.is_empty() {
        return None;
    }
    match m.host.cfg.tex_dyn {
        0 => return Some("dynamic texture handles (DM_VK_TEX_DYN=0)".into()),
        1 => return None,
        _ => {}
    }
    let table = records
        .iter()
        .rfind(|b| b.kind == DRVCB && b.reg == 2 && b.set == SET_DRAW);
    // (no module to read: refused for that when it is made)
    let words = m.decoded(lib, Shader::module(lib, e, BASE)?).ok()?;
    let proof = catch_unwind(|| prove(&words, table.map(|b| b.binding.into()), &arrays));
    let counted = played();
    let why = match proof.unwrap_or_else(|_| Err("rt-pso panicked".into())) {
        Ok(p) if p.refused.is_none() => {
            let k = counted.map_or(1, |p| p.proven.fetch_add(1, Relaxed) + 1);
            if k <= 16 || doubled(k.into()) {
                let read: Vec<String> = p.offsets.iter().map(|o| format!("{o:#x}")).collect();
                m.host.log(&format!(
                    "tex_dyn: {} shader {:016x}: its dynamic texture handles come from c2's tables ({} array reads, c2 bytes {}): loaded with slot indices ({k} such shaders so far)",
                    STAGES[usize::from(e.stage & 7)],
                    e.key,
                    p.sites,
                    if read.is_empty() { "none".into() } else { read.join(" ") }
                ));
            }
            return None;
        }
        Ok(p) => p.refused.unwrap_or_default(),
        Err(why) => why,
    };
    if let Some(p) = counted {
        p.unproven.fetch_add(1, Relaxed);
    }
    Some(format!(
        "dynamic texture handles not proven to come from c2's tables ({why})"
    ))
}

/// Why this device cannot run a shader: its draws are skipped and counted then.
fn refusal(m: &Maker, lib: &View, e: &Entry) -> Option<String> {
    let c = &m.host.c;
    let (meshes, stage) = (c.mesh || c.mesh_compute, e.stage);
    let task_or_mesh = stage == TS || stage == MS;
    let why = if e.flags & (F_NV_PASSTHROUGH | F_NV_VIEWPORT) != 0 {
        "NV-only geometry passthrough / viewport mask (a library built before the gs_passthrough answer)"
    } else if e.flags & F_INTERLOCK != 0 {
        "fragment shader interlock"
    } else if stage == GS && !c.geometry {
        "a geometry shader on a device without geometryShader"
    } else if (stage == TCS || stage == TES) && !c.tessellation {
        "a tessellation shader on a device without tessellationShader"
    } else if (task_or_mesh || e.flags & F_MESH_PRIM != 0) && !meshes {
        // (a pixel shader that reads per-primitive outputs is valid only in a mesh pipeline)
        "a task / mesh shader (or a pixel shader of their per-primitive outputs) on a device without VK_EXT_mesh_shader (or DM_VK_MESH=0)"
    } else if stage == TS && !c.task && !c.mesh_compute {
        "a task shader on a device with mesh shaders but without taskShader"
    } else if task_or_mesh && !fits(e, c) {
        "a task / mesh workgroup larger than the device's (maxTaskWorkGroupInvocations / maxMeshWorkGroupInvocations)"
    } else {
        let records = Shader::records(lib, e);
        if !records.iter().any(|b| b.kind == UNKNOWN) {
            return handles(m, lib, e, records);
        }
        "a binding the build could not place"
    };
    Some(why.into())
}

fn fits(e: &Entry, c: &crate::module::PnModuleHost) -> bool {
    let most = if c.mesh_compute {
        c.compute_invocations
    } else if e.stage == TS {
        c.task_invocations
    } else {
        c.mesh_invocations
    };
    let invocations: u64 = e.local.iter().map(|n| u64::from(*n)).product();
    (1..=u64::from(most)).contains(&invocations)
}

/// Chooses and opens the libraries at the first call; false: there is none to play, for the whole run (said in the log).
///
/// # Safety
/// `source` is readable, its strings null or terminated. After [`crate::module::pn_module_open`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_played_open(source: *const PnPlayedSource) -> bool {
    let opened = catch_unwind(|| {
        PLAYED
            .get_or_init(|| {
                // SAFETY: readable per contract.
                catch_unwind(|| open(maker()?, unsafe { source.as_ref() }?))
                    .ok()
                    .flatten()
            })
            .is_some()
    });
    opened.unwrap_or(false)
}

/// The game's library (a `vka_shlib`), null: none is played.
#[unsafe(no_mangle)]
pub extern "C" fn pn_played_game() -> *const c_void {
    played().map_or(std::ptr::null(), |p| std::ptr::from_ref(p.game).cast())
}

/// The file played, "" without one.
#[unsafe(no_mangle)]
pub extern "C" fn pn_played_path() -> *const c_char {
    played().map_or(c"".as_ptr(), |p| p.path.as_ptr())
}

/// The library played as one number, 0 without one: FNV-1a of its header (chains, game, profile inputs, table sizes, blob
/// size, ABI), which every rebuild or shader update changes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_played_id() -> u64 {
    played().map_or(0, |p| {
        let h = p
            .game
            .head()
            .iter()
            .fold(1_469_598_103_934_665_603u64, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(1_099_511_628_211)
            });
        h.max(1)
    })
}

/// The entry of `key` in the game's library or a mod's, and that library in `lib`; null: in none.
///
/// # Safety
/// `lib` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_played_find(key: u64, lib: *mut *const c_void) -> *const c_void {
    let Some((l, e)) = played().and_then(|p| p.find(key)) else {
        return std::ptr::null();
    };
    if !lib.is_null() {
        // SAFETY: writable per contract.
        unsafe { *lib = std::ptr::from_ref(l).cast() };
    }
    std::ptr::from_ref(e).cast()
}

/// The content hash of the game's shader `key`, 0: not in its library.
#[unsafe(no_mangle)]
pub extern "C" fn pn_played_content(key: u64) -> u64 {
    let game = played().map(|p| p.game);
    game.and_then(|g| Some(g.hash(g.find(key)?))).unwrap_or(0)
}

/// Gives the libraries' pages back; they are read again when they are next used.
#[unsafe(no_mangle)]
pub extern "C" fn pn_played_advise_drop() {
    #[cfg(unix)]
    if let Some(p) = played() {
        for l in std::iter::once(&p.game).chain(&p.mods) {
            // SAFETY: a mapped library.
            unsafe { crate::shader_library::vka_shlib_advise_drop(*l) };
        }
    }
}

/// Whether this device can run the shader of `entry` in `lib`; if not, why in `why` (`cap` bytes).
///
/// # Safety
/// `lib` is a checked `vka_shlib`, `entry` one of its entries, `why` has `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_played_runs(
    lib: *const c_void,
    entry: *const c_void,
    why: *mut c_char,
    cap: usize,
) -> bool {
    let refused = catch_unwind(|| {
        // SAFETY: per contract.
        let (lib, e) = unsafe {
            (
                lib.cast::<View>().as_ref()?,
                entry.cast::<Entry>().as_ref()?,
            )
        };
        refusal(maker()?, lib, e)
    });
    let refused = refused.unwrap_or_else(|_| Some("rt-pso panicked".into()));
    if let Some(r) = &refused {
        // SAFETY: writable per contract.
        unsafe { crate::replay::put_text(why, cap, r) };
    }
    refused.is_none()
}

/// Shaders with dynamic texture handle arrays: proven to read them from c2's tables, or not (refused).
#[unsafe(no_mangle)]
pub extern "C" fn pn_played_handles(proven: bool) -> u32 {
    played().map_or(0, |p| {
        if proven { &p.proven } else { &p.unproven }.load(Relaxed)
    })
}
