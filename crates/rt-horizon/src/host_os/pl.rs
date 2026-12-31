// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_sdk16.c.
//! `nn::pl`: the console's shared fonts and what kind of console it is; and the calls of `nn::fontll`'s font engine that need the host's fonts.
//!
//! The host has none of the console's fonts (0 standard, 1 Simplified Chinese, 2 its extension, 3 Traditional Chinese, 4 Korean, 5 Nintendo's
//! extension) and serves stand-ins:
//! - Nintendo's extension: `DM_SHARED_FONT_EXT` or `$DM_FONT_DIR/nintendo_ext.ttf` (packer/make_ext_font.py makes it: button icons at the
//!   original private-use code points, U+E0E0 is the A button);
//! - Chinese and Korean: `DM_SHARED_FONT`, else `$DM_FONT_DIR/cjk_sc.ttf`, `cjk_tc.ttf`, `cjk_kr.ttf`, else a plain TTF CJK font of the phone,
//!   else the standard font;
//! - the standard font: `DM_SHARED_FONT` or `$DM_FONT_DIR/standard.ttf` (the APK's Noto Sans, third_party/fonts, so that text does not depend on
//!   the phone's fonts), then the system's own. Without any, Splatoon Raiders (SDK 21's GetBuiltInFontData, which then fills nothing) read its
//!   font record uninitialised and crashed at boot (main+0x8109d8).
//!
//! The game's own text uses the fonts of its RomFS; these are for a few places such as system names and button icons.
//!
//! A shared font is a BFTTF: 8 bytes of header and the TTF, which the system archive hides by a XOR. Wonder calls
//! nn::fontll::ScalableFontEngineHelper::Decode(address, size) on it (sdk+0x3093c0), which undoes that in place and returns address + 8; when the
//! first word is the "decoded" mark already it only returns address + 8. So the host gives that mark and the TTF as it is, and the length in
//! the second word as the original hides it ([`crate::font_file`]). Decode would turn a raw TTF into garbage, and the font engine crashes on a wild
//! pointer (main+0x107dbc0). Games that read the address as a TTF get it past the header ([`font_skip`]).

use super::offline::nothing;
use super::{Text, die, guest_sym, lock, takeovers};
use crate::font_file::{pn_hz_font_header, pn_hz_font_unusable, pn_hz_font_variable};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::mem::transmute;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    // loader.c
    safe fn dm_sdk_major() -> c_int;
    safe fn dm_sdk_ounce() -> c_int;
    /// Whether main or an NRO imports a symbol that begins with `prefix`.
    fn dm_game_imports(prefix: *const c_char) -> c_int;
}

/// The BFTTF header's bytes.
const HEADER: usize = 8;

/// A font file in memory of its own: the header, then the file. It stays for the whole run once it is served.
struct Font {
    base: *mut u8,
    /// Of both.
    size: usize,
    path: CString,
}
// SAFETY: the memory is written before anybody else sees it.
unsafe impl Send for Font {}
// SAFETY: as above.
unsafe impl Sync for Font {}

impl Drop for Font {
    fn drop(&mut self) {
        // SAFETY: mapped by `read`, and nobody has it.
        unsafe { libc::munmap(self.base.cast(), self.size) };
    }
}

impl Font {
    /// `None` when the file cannot be opened, or cannot be read whole (which says so).
    fn read(path: &CStr) -> Option<Self> {
        let file = File::open(Path::new(OsStr::from_bytes(path.to_bytes()))).ok()?;
        let n = file.metadata().ok()?.len() as usize;
        let size = n + HEADER;
        // SAFETY: new memory.
        let base = unsafe {
            libc::mmap(
                null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            log(format_args!(
                "[RED] shared font memory allocation failed ({size} bytes)"
            ));
            return None;
        }
        let base = base.cast::<u8>();
        let font = Self {
            base,
            size,
            path: path.into(),
        };
        // SAFETY: the memory behind the header, which nobody else has.
        let body = unsafe { std::slice::from_raw_parts_mut(base.add(HEADER), n) };
        let mut got = 0;
        while got < n {
            match file.read_at(&mut body[got..], got as u64) {
                Ok(more @ 1..) => got += more,
                _ => break,
            }
        }
        if got != n {
            log(format_args!(
                "[RED] shared font read short: {} ({got} / {n} bytes)",
                Text(path.as_ptr())
            ));
            return None;
        }
        // SAFETY: the 8 bytes of the header.
        unsafe { pn_hz_font_header(base, n) };
        Some(font)
    }

    fn ttf(&self) -> *const u8 {
        // SAFETY: past the header.
        unsafe { self.base.add(HEADER) }
    }

    fn ttf_size(&self) -> usize {
        self.size - HEADER
    }

    /// Why the SDK's font engine cannot be handed the file, if so.
    fn unusable(&self) -> Option<&'static CStr> {
        // SAFETY: the file's bytes; the answer is a literal or null.
        unsafe {
            let why = pn_hz_font_unusable(self.ttf(), self.ttf_size());
            (!why.is_null()).then(|| CStr::from_ptr(why))
        }
    }

    /// The file when the engine can take it; else it says why not, as `what`.
    fn usable(path: &CStr, what: &str) -> Option<Self> {
        let font = Self::read(path)?;
        let Some(why) = font.unusable() else {
            return Some(font);
        };
        log(format_args!(
            "shared font ({what}): {} not used: {}",
            Text(path.as_ptr()),
            Text(why.as_ptr())
        ));
        None
    }
}

fn joined(folder: &[u8], file: &str) -> Option<CString> {
    CString::new([folder, b"/", file.as_bytes()].concat()).ok()
}

/// The first of: the player's own font, which is taken unchecked; the font folder's file; then each of the phone's.
fn first(own: Option<&CStr>, file: &str, system: &[&CStr]) -> Option<Font> {
    let folder = env_store::fonts().folder;
    let of_folder = folder.and_then(|f| joined(f.to_bytes(), file));
    let found = own.and_then(Font::read).or_else(|| {
        let others = of_folder.iter().map(CString::as_c_str);
        others
            .chain(system.iter().copied())
            .find_map(|path| Font::usable(path, file))
    })?;
    // SAFETY: the file's bytes.
    let variable = unsafe { pn_hz_font_variable(found.ttf(), found.ttf_size()) };
    log(format_args!(
        "shared font ({file}): {} ({} bytes, BFTTF 'decrypted' header + TTF as is{})",
        Text(found.path.as_ptr()),
        found.ttf_size(),
        if variable { "; a variable font" } else { "" }
    ));
    Some(found)
}

/// The phone's own for the standard font, last because it differs per phone: Android's RobotoStatic-Regular.ttf (Android 13 and later)
/// before Roboto-Regular.ttf, which since Android 12 is a variable font (fvar, gvar, no kern).
const SYSTEM_FONT: [&CStr; 2] = [
    c"/system/fonts/RobotoStatic-Regular.ttf",
    c"/system/fonts/Roboto-Regular.ttf",
];
// A plain TrueType CJK font of the phone, if it has one (older Androids: DroidSansFallback; some ROMs: NotoSans<script>-Regular.ttf). The stock
// Noto Sans CJK is a collection of CFF fonts, which the engine cannot take.
const SIMPLIFIED: [&CStr; 4] = [
    c"/system/fonts/NotoSansSC-Regular.ttf",
    c"/system/fonts/NotoSansHans-Regular.ttf",
    c"/system/fonts/DroidSansFallbackFull.ttf",
    c"/system/fonts/DroidSansFallback.ttf",
];
const TRADITIONAL: [&CStr; 4] = [
    c"/system/fonts/NotoSansTC-Regular.ttf",
    c"/system/fonts/NotoSansHant-Regular.ttf",
    c"/system/fonts/DroidSansFallbackFull.ttf",
    c"/system/fonts/DroidSansFallback.ttf",
];
const KOREAN: [&CStr; 4] = [
    c"/system/fonts/NotoSansKR-Regular.ttf",
    c"/system/fonts/NotoSansKorean-Regular.ttf",
    c"/system/fonts/DroidSansFallbackFull.ttf",
    c"/system/fonts/DroidSansFallback.ttf",
];

/// Of each type: its name for the log, its file in the font folder, and the phone's fonts for it. Types 1 and 2 share a file.
static TYPES: [(&str, &str, &[&CStr]); 6] = [
    ("standard", "standard.ttf", &SYSTEM_FONT),
    ("ChineseSimplified", "cjk_sc.ttf", &SIMPLIFIED),
    ("ExtChineseSimplified", "cjk_sc.ttf", &SIMPLIFIED),
    ("ChineseTraditional", "cjk_tc.ttf", &TRADITIONAL),
    ("Korean", "cjk_kr.ttf", &KOREAN),
    ("NintendoExtension", "nintendo_ext.ttf", &[]),
];
const EXTENSION: usize = 5;

/// What a game sizes an engine's work memory for is Nintendo's fonts, and the stand-in can be far larger: Arial Unicode's 23 MB did not fit the
/// 50 KB Mario Tennis Fever gives its second engine (nn::font's texture cache keeps one per glyph thread), so FSS_load_font ran out of memory
/// (error 201), SetFont failed with 301, every lookup of the "?" glyph missed and nro0+0xaef8a8 crashed on a null pointer (nxnative b6dbb851). An
/// engine gets at least this much of the host's then: what the same game's first engine gets, in which that font loads. Whether Android's
/// stand-in alone fits 50 KB was not checked.
const WORK: usize = 0x80000;
const ENGINES: usize = 64;

/// An engine that runs on the host's memory. The game's buffer stays unused, and `GetPointerToWorkBuffer` still gives it back, which is what
/// the game frees.
struct Work {
    engine: *mut c_void,
    game: *mut c_void,
    host: *mut c_void,
}

struct Fonts {
    /// What each type is served, found at the first question about it; types that come to one file have one font.
    of: [Option<Option<&'static Font>>; 6],
    work: Vec<Work>,
}
// SAFETY: the pointers are only compared, or used by who asked for them.
unsafe impl Send for Fonts {}
static FONTS: Mutex<Fonts> = Mutex::new(Fonts {
    of: [None; 6],
    work: Vec::new(),
});

impl Fonts {
    /// The font of a type:
    /// - 0, the standard one: `DM_SHARED_FONT`, the folder's, the system's;
    /// - 1 to 4: `DM_SHARED_FONT` (the player's one font for all of them), else the folder's, the phone's, then the standard font;
    /// - 5: `DM_SHARED_FONT_EXT`, the folder's, then the standard font, which has no button icons: they draw as an empty box.
    ///
    /// The app sets `DM_SHARED_FONT` to the firmware's standard font, which has only the Chinese and Korean characters that Japanese
    /// shares: the rest drew as "?" (Pokémon Shield in Chinese). The firmware's own fonts for these types come first when they lie beside it (the
    /// importer writes cjk_sc.ttf, cjk_sc_ext.ttf, cjk_tc.ttf and cjk_kr.ttf there).
    fn get(&mut self, kind: usize) -> Option<&'static Font> {
        if let Some(found) = self.of[kind] {
            return found;
        }
        self.of[kind] = Some(None);
        let (name, file, system) = TYPES[kind];
        let env = env_store::fonts();
        let own = match (kind, env.standard) {
            (0, standard) => first(standard, file, system),
            (EXTENSION, _) => first(env.extension, file, system),
            (_, None) => first(None, file, system),
            (_, Some(standard)) => beside(standard, kind, file),
        };
        let fallback = own.is_none() && kind != 0;
        let font = match own {
            Some(own) => {
                let mut before = self.of[..kind].iter().flatten().flatten();
                let same = before.find(|f| f.path == own.path).copied();
                Some(same.unwrap_or_else(|| Box::leak(Box::new(own))))
            }
            None if kind != 0 => self.get(0),
            None => None,
        };
        self.of[kind] = Some(font);
        match font {
            Some(font) => log(format_args!(
                "shared font type {kind} ({name}): {}, {} bytes{}",
                Text(font.path.as_ptr()),
                font.ttf_size(),
                if fallback {
                    " (the standard font: nothing of its own was found)"
                } else {
                    ""
                }
            )),
            None => log(format_args!("shared font type {kind} ({name}): none")),
        }
        if kind == 0 && font.is_none() {
            log(format_args!(
                "[RED] cannot open a usable standard shared font (point DM_SHARED_FONT or DM_FONT_DIR/standard.ttf at a TrueType font)"
            ));
        }
        if kind == EXTENSION && fallback {
            log(format_args!(
                "[YELLOW] Nintendo extended shared font missing (packer/make_ext_font.py generates nintendo_ext.ttf): button icons will be drawn as the notdef box, not the buttons"
            ));
        }
        font
    }
}

/// The firmware's own font of a Chinese or Korean type, in the standard one's folder.
fn beside(standard: &CStr, kind: usize, file: &str) -> Option<Font> {
    let path = standard.to_bytes();
    let folder = &path[..path.iter().rposition(|c| *c == b'/')?];
    let files = [(kind == 2).then_some("cjk_sc_ext.ttf"), Some(file)];
    let mut files = files.into_iter().flatten();
    files.find_map(|file| Font::usable(&joined(folder, file)?, file))
}

/// An unknown type gets the standard font.
fn font(kind: c_int) -> Option<&'static Font> {
    let kind = usize::try_from(kind).ok().filter(|k| *k <= EXTENSION);
    lock(&FONTS).get(kind.unwrap_or(0))
}

// ---------- nn::fontll ----------

type Enter = unsafe extern "C" fn(engine: *mut c_void, what: *const c_char) -> *mut c_void;
type Leave = extern "C" fn(slot: *mut c_void);
// One thread at a time in an engine: rt-scheduler's fontll.rs sets both before a game's thread runs; a test leaves them unset.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static mut dm_fontll_enter: Option<Enter> = None;
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static mut dm_fontll_leave: Option<Leave> = None;

/// Runs the SDK's own `call` on `engine`, alone in it.
fn in_engine<T>(engine: *mut c_void, what: &CStr, call: impl FnOnce() -> T) -> T {
    // SAFETY: set before the first game thread, never after; the slot goes back to where it is from.
    unsafe {
        let slot = dm_fontll_enter.map_or(null_mut(), |enter| enter(engine, what.as_ptr()));
        let result = call();
        if !slot.is_null()
            && let Some(leave) = dm_fontll_leave
        {
            leave(slot);
        }
        result
    }
}

/// The SDK's own function of `name`, which the host's stands before.
fn of_the_sdk(name: &CStr, what: &str) -> *mut c_void {
    // SAFETY: a name.
    let function = unsafe { guest_sym(name.as_ptr()) };
    if function.is_null() {
        die(format_args!(
            "ScalableFontEngine::{what} not found in the guest"
        ));
    }
    function
}
/// Found once.
struct Sdk(*mut c_void);
// SAFETY: a function's address.
unsafe impl Send for Sdk {}
// SAFETY: as above.
unsafe impl Sync for Sdk {}

/// LoadFont takes the TTF itself, so a game that imports Decode (and gets the header) but hands the address straight to LoadFont gets it past
/// the header: The Legend of Zelda: Echoes of Wisdom (1.1.0, SDK 20.5.1) records shared fonts as type 0 and calls no Decode for them; with the
/// header LoadFont failed with 403 and SetFont with 301 on every font, every glyph lookup then returned null and main+0x8b37c crashed at address
/// 0x38 (GitHub PR #55). Only the host's own fonts qualify: Decode's result, the game's own font data and null pass as they are.
unsafe extern "C" fn load_font(
    engine: *mut c_void,
    name: *const c_char,
    data: *const c_void,
    index: c_uint,
    room: c_uint,
) -> u32 {
    type Load =
        unsafe extern "C" fn(*mut c_void, *const c_char, *const c_void, c_uint, c_uint) -> u32;
    static SDK: OnceLock<Sdk> = OnceLock::new();
    let load = SDK.get_or_init(|| {
        Sdk(of_the_sdk(
            c"_ZN2nn6fontll18ScalableFontEngine8LoadFontEPcPKvjj",
            "LoadFont",
        ))
    });
    let ours = {
        let fonts = lock(&FONTS);
        let mut served = fonts.of.iter().flatten().flatten();
        served
            .find(|f| f.base.cast_const().cast() == data)
            .map(|f| f.ttf())
    };
    // SAFETY: the SDK's function, with what the game gave it.
    let result = in_engine(engine, c"LoadFont", || unsafe {
        let data = ours.map_or(data, <*const u8>::cast);
        transmute::<*mut c_void, Load>(load.0)(engine, name, data, index, room)
    });
    static SAID: AtomicBool = AtomicBool::new(false);
    if ours.is_some() && result != 0 && !SAID.swap(true, Relaxed) {
        let name = if name.is_null() { c"?".as_ptr() } else { name };
        log(format_args!(
            "[RED] shared font: ScalableFontEngine::LoadFont({}) of the host's stand-in returned {result}",
            Text(name)
        ));
    }
    result
}

unsafe extern "C" fn initialize(engine: *mut c_void, mut buffer: *mut c_void, mut size: c_uint) {
    type Initialize = unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint);
    static SDK: OnceLock<Sdk> = OnceLock::new();
    let start = SDK.get_or_init(|| {
        Sdk(of_the_sdk(
            c"_ZN2nn6fontll18ScalableFontEngine10InitializeEPvj",
            "Initialize",
        ))
    });
    let mut fonts = lock(&FONTS);
    let mut known = fonts.work.iter().position(|w| w.engine == engine);
    if let Some(i) = known {
        // an engine made anew where an earlier one was: that one's buffer is freed already
        fonts.work[i].game = null_mut();
    }
    if (size as usize) < WORK {
        if known.is_none() && fonts.work.len() < ENGINES {
            // SAFETY: memory of its own, never freed.
            let host = unsafe { libc::malloc(WORK) };
            if host.is_null() {
                die(format_args!("font engine work memory"));
            }
            known = Some(fonts.work.len());
            fonts.work.push(Work {
                engine,
                game: null_mut(),
                host,
            });
        }
        if let Some(i) = known {
            fonts.work[i].game = buffer;
            buffer = fonts.work[i].host;
            size = WORK as c_uint;
        } else {
            log(format_args!(
                "[RED] more than {ENGINES} font engines with a small work buffer: this one keeps the game's"
            ));
        }
    }
    drop(fonts);
    // SAFETY: the SDK's function, on memory of `size`.
    in_engine(engine, c"Initialize", || unsafe {
        transmute::<*mut c_void, Initialize>(start.0)(engine, buffer, size)
    });
}

unsafe extern "C" fn work_buffer(engine: *mut c_void) -> *mut c_void {
    type Get = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    static SDK: OnceLock<Sdk> = OnceLock::new();
    let get = SDK.get_or_init(|| {
        Sdk(of_the_sdk(
            c"_ZN2nn6fontll18ScalableFontEngine22GetPointerToWorkBufferEv",
            "GetPointerToWorkBuffer",
        ))
    });
    let game = {
        let fonts = lock(&FONTS);
        let work = fonts.work.iter().find(|w| w.engine == engine);
        work.map_or(null_mut(), |w| w.game)
    };
    if !game.is_null() {
        return game;
    }
    // SAFETY: the SDK's function on its engine.
    unsafe { transmute::<*mut c_void, Get>(get.0)(engine) }
}

/// Whether a range lies in one of the fonts or the engines' work memory, which the host allocates outside the guest's address space. A companion
/// (Echoes of Wisdom's font reader) reads the game's font list and TTF bytes through `peanuts.c`, only to read.
#[unsafe(no_mangle)]
pub extern "C" fn dm_shared_font_contains(at: usize, n: usize) -> c_int {
    let Some(last) = n.checked_sub(1).and_then(|n| at.checked_add(n)) else {
        return 0;
    };
    let holds = |base: usize, size: usize| base != 0 && at >= base && last - base < size;
    let fonts = lock(&FONTS);
    let mut served = fonts.of.iter().flatten().flatten();
    let in_font = served.any(|f| holds(f.base.addr(), f.size));
    (in_font || fonts.work.iter().any(|w| holds(w.host.addr(), WORK))).into()
}

// ---------- nn::pl ----------

/// How much of the header the game's address leaves out: all, except for a game on SDK 11 or later whose main imports
/// ScalableFontEngineHelper::Decode. The size leaves out as much.
///
/// Super Mario 3D World + Bowser's Fury (SDK 10) records shared fonts as type 0 (main+0x975658), calls no Decode and hands the address as it is to
/// ScalableFontEngine::LoadFont; with the header LoadFont fails with error 403 and SetFont with 301, every lookup of the "?" glyph then misses, and
/// main+0x6c73c0 crashes on a null pointer. Odyssey (7), Link's Awakening (8), Age of Calamity (9) and Three Houses (6) take it the same way.
/// Unity's player hands the address and size of every type straight to FreeType's FT_New_Memory_Face (Patrick's Parabox, SDK 13, Unity 2020.3:
/// main+0x2390b0 maps its OS font names Switch_Font_STD to Switch_Font_NIN_Extended to types 0-5, then main+0x23b2e0), as libnx homebrew does
/// with the same pl offsets; with the header every face failed, so text the game's own font lacks (the Japanese, Korean and Chinese names in its
/// language menu) drew nothing. Its main imports no Decode, as none of the Unity games' does (Engage, Ace Attorney Investigations Collection, Brain
/// Memory Training Academy); Wonder, Breath of the Wild, Tears of the Kingdom and Pokémon Legends: Z-A import it and pass the header to it.
fn font_skip() -> usize {
    static SKIP: OnceLock<usize> = OnceLock::new();
    *SKIP.get_or_init(|| {
        let sdk = dm_sdk_major();
        let decode = c"_ZN2nn6fontll24ScalableFontEngineHelper6Decode";
        // SAFETY: a name.
        let decodes = unsafe { dm_game_imports(decode.as_ptr()) } != 0;
        let skip = if (1..=10).contains(&sdk) || !decodes {
            HEADER
        } else {
            0
        };
        log(format_args!(
            "shared font: {} (SDK {sdk}, main {} ScalableFontEngineHelper::Decode)",
            if skip != 0 {
                "the TTF itself"
            } else {
                "BFTTF header + TTF"
            },
            if decodes {
                "imports"
            } else {
                "does not import"
            }
        ));
        skip
    })
}

extern "C" fn load_state(kind: c_int) -> c_int {
    font(kind).is_some().into()
}

extern "C" fn address(kind: c_int) -> *const u8 {
    // SAFETY: within the header.
    font(kind).map_or(null(), |f| unsafe { f.base.add(font_skip()) })
}

extern "C" fn size(kind: c_int) -> usize {
    font(kind).map_or(0, |f| f.size - font_skip())
}

/// `SharedFontData`.
#[repr(C)]
struct SharedFont {
    kind: u32,
    pad: u32,
    address: *const u8,
    size: usize,
}

/// Every shared font at once (Rhythm Heaven Groove, SDK 21): the SDK asks the pl service for GetSharedFontInOrderOfPriority and, when the fonts
/// are loaded, fills min(count, max) of them with the shared memory's base and each font's offset (sdk+0x40f270), then returns whether they are
/// loaded; the game retries every 10 ms until they are (main+0x501f04). The service's offsets point past each font's header, and the game hands
/// each address straight to ScalableFontEngine::LoadFont (main+0x501ff0), so this always gives the TTF itself, whatever [`font_skip`] says.
/// Unhooked, the SDK opens the pl service and aborts in nn::sm::Initialize. All six types in their numeric order, whatever the language, as the pl
/// service's reimplementations do.
unsafe extern "C" fn every_font(
    count: *mut c_int,
    out: *mut SharedFont,
    room: c_int,
    _language: u64,
) -> u32 {
    let mut n = 0;
    for kind in 0..TYPES.len() {
        let Some(font) = font(kind as c_int) else {
            continue;
        };
        if n < room {
            // SAFETY: the game's list has `room`.
            unsafe {
                out.add(n as usize).write(SharedFont {
                    kind: kind as u32,
                    pad: 0,
                    address: font.ttf(),
                    size: font.ttf_size(),
                })
            };
        }
        n += 1;
    }
    // SAFETY: the game's.
    unsafe { count.write(n) };
    u32::from(n > 0)
}

/// `BuiltInFontDataNx` and `BuiltInFontDataOunce`.
#[repr(C)]
struct BuiltInFont {
    kind: u8,
    pad: [u8; 7],
    address: *const u8,
    size: u64,
}

/// One built-in font (SDK 21's pl, for Switch 2 and Switch 1 types; Splatoon Raiders, sdk+0x59a2b0 and sdk+0x59a670), and whether it is loaded.
/// Unhooked, the SDK connects to pl:u and aborts. The first two bytes are the low bits of the reply's first word, which the game does not read
/// (main+0x36c8518). Types 0-5 are the shared font types, by the file names main maps to them (main+0x36c8020: nintendo_udsg-r_std, _org_zh-cn,
/// _ext_zh-cn, udjxh-db_zh-tw, udsg-r_ko, nintendo_ext). The address is the plain TTF, as [`every_font`]'s, whatever the older
/// GetSharedFontAddress / Decode convention of the game's main is (the Switch 2 Edition of Super Mario Bros. Wonder, whose main imports Decode, got
/// the header with [`font_skip`]'s answer; PR #1639 upstream).
unsafe extern "C" fn built_in(out: *mut BuiltInFont, kind: c_int) -> u32 {
    let Some(font) = font(kind) else {
        return 0;
    };
    // SAFETY: the game's.
    unsafe {
        out.write(BuiltInFont {
            kind: kind as u8,
            pad: [0; 7],
            address: font.ttf(),
            size: font.ttf_size() as u64,
        })
    };
    1
}

/// Several at once (Kirby and the Forgotten Land - Nintendo Switch 2 Edition, SDK 19.3.7: sdk+0x4fc780, from main+0x65b534): `kinds` has `n`
/// type bytes (the game asks for 0-5). The SDK takes at most 6, asks the pl service for them, fills one entry per font it returns as
/// GetBuiltInFontData's (sdk+0x4fc650) and returns whether they are loaded. The game retries every 100 ms until they are. Unhooked, the SDK connects
/// to pl:u and aborts (result 0xe15, sdk+0x4fd4a4). The fonts come in the order asked.
unsafe extern "C" fn built_in_set(
    count: *mut c_int,
    out: *mut BuiltInFont,
    kinds: *const u8,
    n: c_int,
) -> u32 {
    let mut found = 0;
    for i in 0..n.clamp(0, 6) as usize {
        // SAFETY: the game's lists.
        found += unsafe { built_in(out.add(found as usize), (*kinds.add(i)).into()) };
    }
    // SAFETY: as above.
    unsafe { count.write(found as c_int) };
    u32::from(found > 0)
}

/// What the loaded sdk module was built for (its spec string). A Switch 1 program hears no: Mario 1.2.1 (program 0, SDK 16) decides by it whether
/// to count add-on content (the upgrade pack) and to suggest the Switch 2 Edition; a Switch 2 program (the Edition's program 1, SDK 21) hears yes
/// (PR #1639 upstream).
extern "C" fn on_ounce() -> u32 {
    dm_sdk_ounce() as u32
}

/// The host never enters VR (the Labo VR goggles), and answers what the SDK's own returns when pctl::CheckStereoVisionPermission refuses
/// (`misc.rs`): 0xd08e (The Legend of Zelda: Breath of the Wild, sdk+0x412970; Super Smash Bros. Ultimate tests it with cbz).
extern "C" fn begin_vr() -> u32 {
    log(format_args!("pl::BeginVrMode (the host does not enter VR)"));
    0xd08e
}
extern "C" fn no_vr() -> u32 {
    0
}

takeovers! { pn_hle_pl_force:
    c"_ZN2nn6fontll18ScalableFontEngine8LoadFontEPcPKvjj" => load_font, c"shared font BFTTF allocation base → TTF payload; parsing and errors stay in the SDK";
    c"_ZN2nn6fontll18ScalableFontEngine10InitializeEPvj" => initialize, c"a work buffer the stand-in font fits in; the engine itself stays in the SDK";
    c"_ZN2nn6fontll18ScalableFontEngine22GetPointerToWorkBufferEv" => work_buffer, c"the game's own buffer, also when the engine runs on host memory";
    c"_ZN2nn2pl22GetSharedFontLoadStateENS0_14SharedFontTypeE" => load_state, c"shared font load state: loaded (1)";
    c"_ZN2nn2pl20GetSharedFontAddressENS0_14SharedFontTypeE" => address, c"shared font address → BFTTF header (the TTF itself for most games: font_skip)";
    // SDK 22's request to load the Switch 1 fonts into a buffer of the game's goes through the pl service, and any failure aborts (PR 1434): the
    // stand-in fonts come from the host's memory, so the buffer is left as it is
    c"_ZN2nn2pl17RequestLoadNxFontEPvm" => nothing, c"load the shared fonts into the game's buffer; the stand-in fonts need none of it";
    c"_ZN2nn2pl17GetSharedFontSizeENS0_14SharedFontTypeE" => size, c"shared font size → 8-byte header + stand-in font file size (without the header for most games: font_skip)";
    c"_ZN2nn2pl13GetSharedFontEPiPNS0_14SharedFontDataEiNS_8settings12LanguageCodeE" => every_font, c"every shared font: the stand-in TTFs (past the BFTTF header), types 0-5 in order";
    c"_ZN2nn2pl18GetBuiltInFontDataEPNS0_17BuiltInFontDataNxENS0_17BuiltInFontTypeNxEb" => built_in, c"one built-in font (Switch 1 type): the stand-in TTFs";
    c"_ZN2nn2pl18GetBuiltInFontDataEPNS0_20BuiltInFontDataOunceENS0_20BuiltInFontTypeOunceEb" => built_in, c"one built-in font (Switch 2 type): the stand-in TTFs";
    c"_ZN2nn2pl21GetBuiltInFontDataSetEPiPNS0_20BuiltInFontDataOunceEPKNS0_20BuiltInFontTypeOunceEiNS_8settings12LanguageCodeEb" => built_in_set, c"several built-in fonts (Switch 2 types): the stand-in TTFs, in the order asked";
    c"_ZN2nn2pl16IsRunningOnOunceEv" => on_ounce, c"running on Switch 2: as the loaded SDK was built";
    // Breath of the Wild (SDK 20) asks for the shared fonts to be loaded before it asks for their state
    c"_ZN2nn2pl21RequestSharedFontLoadENS0_14SharedFontTypeE" => nothing, c"request shared font load; the stand-in font is always available, no-op";
    c"_ZN2nn2pl8IsVrModeEv" => no_vr, c"VR mode: no";
    c"_ZN2nn2pl11BeginVrModeEv" => begin_vr, c"enter VR mode (through am); the host does not: stereo vision not permitted";
    c"_ZN2nn2pl9EndVrModeEv" => nothing, c"leave VR mode (through am)";
}
