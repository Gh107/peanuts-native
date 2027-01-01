// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Thread-safe, process-lifetime-stable environment snapshot store for C/Rust host boundaries.
//!
//! Captures process environment variables via `std::env::vars_os()` once on initialization (and
//! on explicit [`pn_rt_env_refresh`] calls after launcher `setenv` / `DM_CTL` updates) so runtime
//! C and Rust subsystems read configuration without calling POSIX `getenv()` concurrently with
//! `setenv()` or repeatedly scanning `environ`.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_longlong, c_ulonglong};
use std::ptr;
use std::sync::{OnceLock, RwLock};

struct EnvStore {
    entries: HashMap<String, usize>,
    overrides: HashMap<String, Option<usize>>,
    /// Append-only NUL-terminated UTF-8 byte buffers so returned `*const c_char` pointers never move
    /// or become dangling across `refresh()` or `set_override()`.
    pool: Vec<Box<[u8]>>,
    dedup: HashMap<String, usize>,
}

impl EnvStore {
    fn from_process_env() -> Self {
        let mut store = Self {
            entries: HashMap::new(),
            overrides: HashMap::new(),
            pool: Vec::new(),
            dedup: HashMap::new(),
        };
        store.reload_process_env();
        store
    }

    fn intern(&mut self, value: &str) -> usize {
        if let Some(&idx) = self.dedup.get(value) {
            return idx;
        }
        let clean = match value.find('\0') {
            Some(pos) => &value[..pos],
            None => value,
        };
        if let Some(&idx) = self.dedup.get(clean) {
            return idx;
        }
        let mut bytes = Vec::with_capacity(clean.len() + 1);
        bytes.extend_from_slice(clean.as_bytes());
        bytes.push(0);
        let idx = self.pool.len();
        self.pool.push(bytes.into_boxed_slice());
        self.dedup.insert(clean.to_owned(), idx);
        idx
    }

    fn reload_process_env(&mut self) {
        self.entries.clear();
        for (k_os, v_os) in std::env::vars_os() {
            let Ok(k) = k_os.into_string() else {
                continue;
            };
            let v = v_os.to_string_lossy();
            let idx = self.intern(&v);
            self.entries.insert(k, idx);
        }
    }

    fn get_ptr(&self, key: &str) -> *const c_char {
        if let Some(ovr) = self.overrides.get(key) {
            return match ovr {
                Some(idx) => self.pool[*idx].as_ptr().cast::<c_char>(),
                None => ptr::null(),
            };
        }
        match self.entries.get(key) {
            Some(idx) => self.pool[*idx].as_ptr().cast::<c_char>(),
            None => ptr::null(),
        }
    }

    fn get_override_str(&self, key: &str) -> Option<Option<String>> {
        let ovr = self.overrides.get(key)?;
        match ovr {
            Some(idx) => {
                let s = unsafe { CStr::from_ptr(self.pool[*idx].as_ptr().cast::<c_char>()) }
                    .to_str()
                    .ok()
                    .map(str::to_owned);
                Some(s)
            }
            None => Some(None),
        }
    }

    fn set_override(&mut self, key: &str, value: Option<&str>) {
        let slot = value.map(|v| self.intern(v));
        self.overrides.insert(key.to_owned(), slot);
    }
}

static STORE: OnceLock<RwLock<EnvStore>> = OnceLock::new();

fn global_store() -> &'static RwLock<EnvStore> {
    STORE.get_or_init(|| RwLock::new(EnvStore::from_process_env()))
}

pub(crate) fn get_var(key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    if let Ok(guard) = global_store().read()
        && let Some(ovr) = guard.get_override_str(key)
    {
        return ovr;
    }
    std::env::var(key).ok()
}

/// An on/off switch, `None` when it is not set: off for 0 and for anything that is no number, as C's `atoi` reads it.
fn switch(key: &str) -> Option<bool> {
    let value = get_var(key)?;
    let digits = value.trim_start().trim_start_matches(['+', '-']);
    let mut number = digits.bytes().take_while(u8::is_ascii_digit);
    Some(number.any(|d| d != b'0'))
}

/// Startup configuration for generic `pnk_tune.tsv` runtime tuning gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnkTuneEnv {
    /// `DM_PNK_TUNE` (default `true`; `"0"` disables without touching disk).
    pub enabled: bool,
    /// `DM_PNK_TUNE_PATH` (explicit path to `pnk_tune.tsv`, if non-empty).
    pub path: Option<String>,
    /// `DM_PROFILE_PATH` (used for sibling discovery when explicit path is unset).
    pub profile_path: Option<String>,
    /// `DM_PNK_TUNE_OVERRIDES` (comma/semicolon `key=val` list, if non-empty).
    pub overrides: Option<String>,
}

/// Reads generic `pnk_tune` settings from `env_store` without caching so startup and tests stay live.
pub fn pnk_tune_env() -> PnkTuneEnv {
    let non_empty = |k: &str| get_var(k).filter(|s| !s.is_empty());
    let enabled = non_empty("DM_PNK_TUNE")
        .and_then(|v| crate::parse::parse_c_bool(&v))
        .unwrap_or(true);
    PnkTuneEnv {
        enabled,
        path: non_empty("DM_PNK_TUNE_PATH"),
        profile_path: non_empty("DM_PROFILE_PATH"),
        overrides: non_empty("DM_PNK_TUNE_OVERRIDES"),
    }
}

/// `DM_THERMAL_CAP=0`, read once: nothing is taken back for the phone's headroom (`rt-gpu-hal` `heat.rs`).
pub fn thermal_cap_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| switch("DM_THERMAL_CAP") == Some(false))
}

/// `DM_SPARSE3D_STD`, read once: 0 keeps the automatic layout of a sparse 3D texture, to compare (`rt-texture` `layout`).
pub fn sparse_3d_standard() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_SPARSE3D_STD").unwrap_or(true))
}

/// `PN_AUDIO_FOLLOW`: how far the sound follows the game's pace, 0 off, 1 within 1 % (the default), 2 in full (`rt-scheduler`
/// `audio_follow`).
pub fn audio_follow() -> u8 {
    get_var("PN_AUDIO_FOLLOW").map_or(1, |v| follow_mode(&v))
}

/// As C's `atoi` read it: 0 for text that is no number. Another number is the default.
fn follow_mode(value: &str) -> u8 {
    let value = value.trim_start();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let end = digits.find(|c: char| !c.is_ascii_digit());
    match digits[..end.unwrap_or(digits.len())].trim_start_matches('0') {
        "" => 0,
        "2" if !value.starts_with('-') => 2,
        _ => 1,
    }
}

#[test]
fn how_far_the_sound_follows() {
    for (value, mode) in [
        ("0", 0),
        ("1", 1),
        (" 2", 2),
        ("+02x", 2),
        ("", 0),
        ("on", 0),
        ("-2", 1),
        ("-0", 0),
        ("3", 1),
        ("20", 1),
    ] {
        assert_eq!(follow_mode(value), mode, "{value:?}");
    }
}

/// `DM_UE_TEXTURE_POOL`, the megabytes Unreal's texture streaming pool is raised to (`rt-horizon` `ue_cvar.rs`, which asks once);
/// `None` when it is not set.
pub fn ue_texture_pool() -> Option<i32> {
    get_var("DM_UE_TEXTURE_POOL").map(|value| atoi(&value))
}

/// Whether the player's RAM saver is on: the launcher's switch lets texture memory go to storage too. The shader kind alone is the
/// default on a phone with little RAM.
pub fn ram_saver() -> bool {
    get_var("DM_MEM_FILEBACK_KINDS").is_some_and(|kinds| kinds.contains("texture"))
}

#[test]
fn a_number_as_c_reads_it() {
    for (text, number) in [
        ("1000", 1000),
        (" \t\n\x0b\x0c\r+12 MB", 12),
        ("-1", -1),
        ("0x10", 0),
        ("", 0),
        ("- 5", 0),
        ("+-5", 0),
        ("\u{a0}5", 0),
        ("4294967297", 1),
        ("9223372036854775807", -1),
        ("99999999999999999999", -1),
        ("-99999999999999999999", 0),
    ] {
        assert_eq!(atoi(text), number, "{text:?}");
    }
}

/// Initializes the single-boundary process environment snapshot if not yet initialized.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_env_init() {
    let _ = global_store();
}

/// Re-reads the process environment into the snapshot store while keeping earlier pointers valid
/// and preserving explicit runtime overrides.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_env_refresh() {
    // Intended for single-threaded startup and launcher handoff transitions (`main`,
    // `nxhost_env_changed`); post-startup updates should use `pn_rt_env_set_override`.
    if let Some(lock) = STORE.get() {
        if let Ok(mut guard) = lock.write() {
            guard.reload_process_env();
        }
    } else {
        let _ = global_store();
    }
    // A string table read before the launcher's environment (DM_TEMP and its writable folder included) follows it.
    let _ = std::panic::catch_unwind(crate::strings::refresh_strings_if_read);
    let _ = std::panic::catch_unwind(crate::parse::refresh_cached_oq_env);
}

/// What the launcher says of the game's clock, by the profile the app has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GameClock {
    /// `DM_FPS_ELAPSED_STEP`: a main prepared with this profile steps by elapsed time.
    pub named: bool,
    /// `DM_FPS_COUNTS_FRAMES`: without that the game counts frames at 60.
    pub counts_frames: bool,
    /// `DM_FPSLOCKER`: the clock is in memory rows, which this main may not have.
    pub rows: bool,
}

/// [`GameClock`], read once.
pub fn game_clock() -> GameClock {
    static CLOCK: OnceLock<GameClock> = OnceLock::new();
    *CLOCK.get_or_init(|| GameClock {
        named: switch("DM_FPS_ELAPSED_STEP").unwrap_or(false),
        counts_frames: switch("DM_FPS_COUNTS_FRAMES").unwrap_or(false),
        rows: get_var("DM_FPSLOCKER").is_some_and(|v| !v.is_empty()),
    })
}

/// `DM_NVN_QUEUE_FENCE=1`, read once: `nvnQueueFenceSync` takes its own queue's last fence, not the last of any queue.
pub fn queue_fence() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_NVN_QUEUE_FENCE") == Some(true))
}

/// A value of the snapshot, which keeps every text it gave out.
fn raw(key: &CStr) -> Option<&'static CStr> {
    // SAFETY: a C string that is never freed, or null.
    unsafe {
        let value = pn_rt_env_get(key.as_ptr());
        (!value.is_null()).then(|| CStr::from_ptr(value))
    }
}

/// `DM_OODLE_JOB`: the job file for the game's own decoder (`rt-horizon` `decoder_run.rs`).
pub fn oodle_job() -> Option<&'static CStr> {
    raw(c"DM_OODLE_JOB").filter(|job| !job.is_empty())
}

/// `DM_OODLE_SERVE`, whatever its value: the game's own decoder answers on stdin and stdout.
pub fn oodle_serve() -> bool {
    raw(c"DM_OODLE_SERVE").is_some()
}

/// `DM_EOS_STANDIN`, read once: 1 turns the offline EOS stand-in on whatever the modules (`rt-horizon` `eos.rs`), any other
/// value off; `None` when it is not set or empty.
pub fn eos_stand_in() -> Option<bool> {
    static FORCED: OnceLock<Option<bool>> = OnceLock::new();
    *FORCED.get_or_init(|| forced(&get_var("DM_EOS_STANDIN")?))
}

fn forced(value: &str) -> Option<bool> {
    (!value.is_empty()).then(|| atoi(value) == 1)
}

/// `DM_GUEST_SPAWN_TEST`: the check of the host's own guest threads (`rt-scheduler` `guest_thread.rs`); 2 also keeps one.
pub fn guest_spawn_test() -> Option<i32> {
    get_var("DM_GUEST_SPAWN_TEST").map(|value| atoi(&value))
}

/// C's `atoi`.
pub(crate) fn atoi(value: &str) -> i32 {
    let blank = |c| matches!(c, '\t'..='\r' | ' ');
    let value = value.trim_start_matches(blank);
    let (sign, digits) = match value.strip_prefix('-') {
        Some(digits) => (-1, digits),
        None => (1, value.strip_prefix('+').unwrap_or(value)),
    };
    let digits = digits.bytes().take_while(u8::is_ascii_digit);
    digits.fold(0i64, |v, b| {
        v.saturating_mul(10)
            .saturating_add(sign * i64::from(b - b'0'))
    }) as i32
}

#[test]
fn the_switch_is_on_for_one_only() {
    assert_eq!(forced(""), None);
    for on in ["1", " 1", "\x0b+1x", "01", "4294967297"] {
        assert_eq!(forced(on), Some(true), "{on:?}");
    }
    for off in ["0", "2", "-1", "on", " ", "99999999999999999999"] {
        assert_eq!(forced(off), Some(false), "{off:?}");
    }
}

/// `DM_HLECOUNT` and `DM_HLECOUNT_AT`: the file of the HLE call counts, and the seconds of its snapshots.
pub struct HleCount {
    /// `%d` in it is the process ID.
    pub file: String,
    /// `<s>[,<s>…]` from process start, empty without the switch.
    pub at: String,
}

/// [`HleCount`], read once, `None` without `DM_HLECOUNT`.
pub fn hle_count() -> Option<&'static HleCount> {
    static ASKED: OnceLock<Option<HleCount>> = OnceLock::new();
    let read = || {
        Some(HleCount {
            file: get_var("DM_HLECOUNT")?,
            at: get_var("DM_HLECOUNT_AT").unwrap_or_default(),
        })
    };
    ASKED.get_or_init(read).as_ref()
}

/// The C side's `pn_env_get`: the value as it is, valid for the whole run.
pub(crate) fn pn_env_get(key: &str) -> Option<&'static CStr> {
    let value = global_store().read().ok()?.get_ptr(key);
    // SAFETY: the store never moves or frees a string.
    (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) })
}

/// Clock-poll backoff is opt-in and fixed for the lifetime of the game.
pub fn yield_clock_mode() -> u32 {
    static MODE: OnceLock<u32> = OnceLock::new();
    *MODE.get_or_init(|| match pn_env_get("DM_YIELD_CLOCK").map(CStr::to_bytes) {
        Some(b"1") => 1,
        Some(b"2") => 2,
        _ => 0,
    })
}

/// `DM_DETCLOCK`, read once: the guest clock's step per present in ns, 0 without it (`rt-horizon` `host_os`).
pub fn det_clock_step() -> u64 {
    unsafe extern "C" {
        fn strtoull(text: *const c_char, end: *mut *mut c_char, base: c_int) -> c_ulonglong;
    }
    static STEP: OnceLock<u64> = OnceLock::new();
    *STEP.get_or_init(|| {
        // SAFETY: a C string; no end is asked for.
        pn_env_get("DM_DETCLOCK").map_or(0, |v| unsafe { strtoull(v.as_ptr(), ptr::null_mut(), 0) })
    })
}

/// `DM_GLSLC_CAPTURE`: the folder for the shaders a game compiles at run time (`rt-horizon` `host_os/glslc.rs`).
pub fn glslc_capture() -> Option<&'static CStr> {
    pn_env_get("DM_GLSLC_CAPTURE")
}

/// `DM_GAME_ENV`: what the game's own `getenv` answers, in place of the profile's `game_env` (`rt-horizon` `host_os`).
pub fn game_env() -> Option<&'static CStr> {
    pn_env_get("DM_GAME_ENV")
}

/// `DM_OPUS_SDK`: the hardware Opus decoder's packets go to the SDK's decoder, not to the game's libopus (`rt-horizon`
/// `host_os/opus.rs`).
pub fn opus_from_sdk() -> bool {
    switch("DM_OPUS_SDK") == Some(true)
}

/// `DM_OPUS_DUMP`: the file that gets each decode of the hardware Opus decoder's C interface.
pub fn opus_dump() -> Option<String> {
    get_var("DM_OPUS_DUMP")
}

/// What the start says of local wireless over IP (`rt-multiplayer` `local/node/env.rs`).
pub struct CoopEnv {
    /// `DM_COOP`: `auto[:<port>]`, `join:<IPv4>[:<port>]`, `host:<port>` or off.
    pub coop: Option<&'static CStr>,
    /// `DM_UID`: this device's player, 32 hex digits.
    pub uid: Option<&'static CStr>,
    /// `DM_COOP_JOIN`: the launcher's Join address.
    pub join: Option<&'static CStr>,
    /// `DM_COOP_INTERNET`, `DM_COOP_ROOM` and `DM_COOP_RELAY`: internet play, its room code and its relay.
    pub internet: Option<&'static CStr>,
    pub room: Option<&'static CStr>,
    pub relay: Option<&'static CStr>,
    /// `DM_COOP_TCP`: game datagrams over the control link.
    pub tcp: Option<&'static CStr>,
    /// `DM_COOP_DISCOVERY`: 0 dials no found hosts.
    pub discovery: Option<&'static CStr>,
}

pub fn coop_env() -> CoopEnv {
    CoopEnv {
        coop: pn_env_get("DM_COOP"),
        uid: pn_env_get("DM_UID"),
        join: pn_env_get("DM_COOP_JOIN"),
        internet: pn_env_get("DM_COOP_INTERNET"),
        room: pn_env_get("DM_COOP_ROOM"),
        relay: pn_env_get("DM_COOP_RELAY"),
        tcp: pn_env_get("DM_COOP_TCP"),
        discovery: pn_env_get("DM_COOP_DISCOVERY"),
    }
}

/// What the start says of the servers online play may trust (`rt-multiplayer` `online/trust/tls.rs`).
pub struct TrustEnv {
    /// `PN_ONLINE_CA_FILE`: the provider's root certificate, a PEM file.
    pub ca_file: Option<&'static CStr>,
    /// `PN_ONLINE_PROVIDER`: the provider's name.
    pub provider: Option<&'static CStr>,
    /// `PN_ONLINE_PIN`: `host=key` pairs.
    pub pin: Option<&'static CStr>,
    /// `PN_NEXTENDO_PIN`: more of them, the tests' own.
    pub nextendo_pin: Option<&'static CStr>,
}

pub fn trust_env() -> TrustEnv {
    TrustEnv {
        ca_file: pn_env_get("PN_ONLINE_CA_FILE"),
        provider: pn_env_get("PN_ONLINE_PROVIDER"),
        pin: pn_env_get("PN_ONLINE_PIN"),
        nextendo_pin: pn_env_get("PN_NEXTENDO_PIN"),
    }
}

/// What the start says of online play itself (`rt-multiplayer` `online/host`). The launcher alone sets these.
pub struct OnlineEnv {
    /// `PN_ONLINE`: 1 asks for online play.
    pub online: Option<&'static CStr>,
    /// `PN_ONLINE_PROVIDER`: the provider's name.
    pub provider: Option<&'static CStr>,
    /// `PN_ONLINE_PID`, `PN_ONLINE_TOKEN`, `PN_ONLINE_ID_TOKEN`: the account. The first two with their older `PN_NEXTENDO_*` name.
    pub pid: Option<&'static CStr>,
    pub token: Option<&'static CStr>,
    pub id_token: Option<&'static CStr>,
    /// `PN_NEXTENDO_PID` as it is, and `PN_ONLINE_LEGACY_NEXTENDO`: they ask for the old provider's addresses.
    pub legacy_pid: Option<&'static CStr>,
    pub legacy: Option<&'static CStr>,
    /// `PN_ONLINE_SERVER` and `PN_ONLINE_NAT`: where the DNS redirect goes, with their older `PN_NEXTENDO_*` names.
    pub server: Option<&'static CStr>,
    pub nat: Option<&'static CStr>,
    /// `PN_ONLINE_REDIRECT_SUFFIXES` and `PN_ONLINE_REDIRECT_EXACT`: more names to redirect.
    pub redirect_suffixes: Option<&'static CStr>,
    pub redirect_exact: Option<&'static CStr>,
}

pub fn online_env() -> OnlineEnv {
    // an empty value counts as none
    let either = |key, older| {
        pn_env_get(key)
            .filter(|v| !v.is_empty())
            .or_else(|| pn_env_get(older))
    };
    OnlineEnv {
        online: pn_env_get("PN_ONLINE"),
        provider: pn_env_get("PN_ONLINE_PROVIDER"),
        pid: either("PN_ONLINE_PID", "PN_NEXTENDO_PID"),
        token: either("PN_ONLINE_TOKEN", "PN_NEXTENDO_TOKEN"),
        id_token: pn_env_get("PN_ONLINE_ID_TOKEN"),
        legacy_pid: pn_env_get("PN_NEXTENDO_PID"),
        legacy: pn_env_get("PN_ONLINE_LEGACY_NEXTENDO"),
        server: either("PN_ONLINE_SERVER", "PN_NEXTENDO_SERVER"),
        nat: either("PN_ONLINE_NAT", "PN_NEXTENDO_NAT"),
        redirect_suffixes: pn_env_get("PN_ONLINE_REDIRECT_SUFFIXES"),
        redirect_exact: pn_env_get("PN_ONLINE_REDIRECT_EXACT"),
    }
}

/// `PN_NET_TRACE=1`, read once: a log line for each socket and ssl call of online play.
pub fn net_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        pn_env_get("PN_NET_TRACE").is_some_and(|v| v.to_bytes().first() == Some(&b'1'))
    })
}

/// `DM_ALLOC_BIG_ALIGN` (`rt-memory` `sa_align`).
pub fn alloc_big_align() -> Option<&'static CStr> {
    pn_env_get("DM_ALLOC_BIG_ALIGN")
}

/// `DM_PROFILE_PATH` (`rt-memory` `sa_align` sibling `runtime.toml` discovery).
pub fn profile_path() -> Option<&'static CStr> {
    pn_env_get("DM_PROFILE_PATH")
}

/// What the start says of the cheats (`rt-horizon` `host_os/cheats.rs`).
pub struct CheatEnv {
    /// `DM_CHEATS`: their folder; without it `<DM_ROOT>/cheats`.
    pub folder: Option<&'static CStr>,
    pub root: Option<&'static CStr>,
    /// `DM_CHEATS_ANY_BUILD=1`: with no file of this build, the folder's single file of another one.
    pub any_build: bool,
    /// `DM_CHEATS_ON=<name>,...`: cheats turned on at the start.
    pub wanted: Option<&'static CStr>,
    /// `DM_CHEATS_DEBUG`, set to anything: every applied write is logged.
    pub debug: bool,
}

pub fn cheats() -> CheatEnv {
    CheatEnv {
        folder: pn_env_get("DM_CHEATS"),
        root: pn_env_get("DM_ROOT"),
        any_build: switch("DM_CHEATS_ANY_BUILD") == Some(true),
        wanted: pn_env_get("DM_CHEATS_ON"),
        debug: pn_env_get("DM_CHEATS_DEBUG").is_some(),
    }
}

/// Where the start keeps the game's files (`rt-horizon` `host_os/fs.rs`).
pub struct FsEnv {
    /// `DM_ROMFS`: the RomFS, a folder, an image or a package; without it `romfs` in the game's folder.
    pub romfs: Option<&'static CStr>,
    /// `DM_NSP_ROMFS`, a diagnostic: the dumps to read it from in place of that.
    pub nsp_romfs: Option<&'static CStr>,
    /// `DM_ROMFS_OVERLAY`, `DM_SDCARD_OVERLAY`: the mods' folders, separated by ':'.
    pub romfs_overlay: Option<&'static CStr>,
    pub sd_overlay: Option<&'static CStr>,
    /// `DM_ROMFS_SUBST`: other files for damaged ones, in place of the profile's list.
    pub romfs_subst: Option<&'static CStr>,
    /// `DM_ROOT`: the game's folder; without it `dm-work` in `HOME`.
    pub root: Option<&'static CStr>,
    pub home: Option<&'static CStr>,
    /// `DM_TEMP` as [`crate::temp_dir`] resolves it.
    pub temp: Option<&'static CStr>,
    pub sd_card: Option<&'static CStr>,
    pub save: Option<&'static CStr>,
    /// `DM_SAVE_SYNC`: the folder a cloud keeps.
    pub save_sync: Option<&'static CStr>,
    /// `DM_MII_MODEL`: the MiiModel of the player's firmware.
    pub mii_model: Option<&'static CStr>,
    /// `DM_PROGRAM_ID`, `DM_NX_KEYS`: the title and the keys file for the dumps.
    pub program: Option<&'static CStr>,
    pub keys: Option<&'static CStr>,
    /// `DM_NUP_CACHE_MB`, `DM_NUP_DISK_MB`, `TMPDIR`: the cache of a package's files.
    pub nup_cache: Option<&'static CStr>,
    pub nup_disk: Option<&'static CStr>,
    pub tmpdir: Option<&'static CStr>,
}

pub fn fs() -> FsEnv {
    let temp = crate::strings::pn_rt_config_str(crate::strings::PnConfigStrId::Temp);
    FsEnv {
        romfs: pn_env_get("DM_ROMFS"),
        nsp_romfs: pn_env_get("DM_NSP_ROMFS"),
        romfs_overlay: pn_env_get("DM_ROMFS_OVERLAY"),
        sd_overlay: pn_env_get("DM_SDCARD_OVERLAY"),
        romfs_subst: pn_env_get("DM_ROMFS_SUBST"),
        root: pn_env_get("DM_ROOT"),
        home: pn_env_get("HOME"),
        // SAFETY: the table never frees a string.
        temp: (!temp.is_null()).then(|| unsafe { CStr::from_ptr(temp) }),
        sd_card: pn_env_get("DM_SDCARD"),
        save: pn_env_get("DM_SAVE"),
        save_sync: pn_env_get("DM_SAVE_SYNC"),
        mii_model: pn_env_get("DM_MII_MODEL"),
        program: pn_env_get("DM_PROGRAM_ID"),
        keys: pn_env_get("DM_NX_KEYS"),
        nup_cache: pn_env_get("DM_NUP_CACHE_MB"),
        nup_disk: pn_env_get("DM_NUP_DISK_MB"),
        tmpdir: pn_env_get("TMPDIR"),
    }
}

/// `DM_ROMFS_PROGRAM_<n>`: the RomFS of the game's program `n`.
pub fn program_romfs(n: c_int) -> Option<&'static CStr> {
    pn_env_get(&"DM_ROMFS_PROGRAM_%d".replace("%d", &n.to_string()))
}

/// `DM_AOC_OVERLAY_<n>`: the mods' folders for add-on content `n`.
pub fn add_on_overlay(n: c_int) -> Option<&'static CStr> {
    pn_env_get(&"DM_AOC_OVERLAY_%d".replace("%d", &n.to_string()))
}

/// `DM_ROMFS_ZSTD_CHECK=0`: a `.zs` file that is no zstd stream is served as it is stored.
pub fn romfs_zstd_check() -> bool {
    !pn_env_get("DM_ROMFS_ZSTD_CHECK").is_some_and(|v| v.to_bytes().starts_with(b"0"))
}

/// `DM_FSLOG`: the file that lists every read, and `DM_FSLOG_HASH`: with a hash of what was read.
pub fn fs_log() -> (Option<&'static CStr>, bool) {
    (
        pn_env_get("DM_FSLOG"),
        pn_env_get("DM_FSLOG_HASH").is_some(),
    )
}

/// `DM_SAVE_WATCH`, `DM_SAVE_DUMP_AFTER`: after how many seconds without a Commit, and with one, the threads are dumped; 0 never.
pub fn save_watch() -> (i64, i64) {
    let seconds = |v: Option<&CStr>| v.map_or(0, |v| leading(v.to_bytes()));
    (
        seconds(pn_env_get("DM_SAVE_WATCH")),
        seconds(pn_env_get("DM_SAVE_DUMP_AFTER")),
    )
}

/// `DM_TEST_KILL_AT`, `DM_TEST_FS_FAIL` (`write:<n>[:<errno>]`): the save write at which the tests kill the process or fail it.
pub fn save_test() -> (Option<&'static CStr>, Option<&'static CStr>) {
    (pn_env_get("DM_TEST_KILL_AT"), pn_env_get("DM_TEST_FS_FAIL"))
}

/// `DM_TEST_FS_FAILAT`: the steps of a save the tests let fail.
pub fn fs_test_fail_at() -> Option<&'static CStr> {
    pn_env_get("DM_TEST_FS_FAILAT")
}

/// `DM_XBOX_LABELS`, `DM_PAD_LABELLED`: the letters on the buttons of the player's pad.
pub fn button_labels() -> (i64, i64) {
    let number = |v: Option<&CStr>| v.map_or(0, |v| leading(v.to_bytes()));
    (
        number(pn_env_get("DM_XBOX_LABELS")),
        number(pn_env_get("DM_PAD_LABELLED")),
    )
}

/// The number `text` begins with, 0 for none (`atoi`).
pub fn leading(text: &[u8]) -> i64 {
    let text = text.trim_ascii_start();
    let digits = text.strip_prefix(b"-").or(text.strip_prefix(b"+"));
    let digits = digits.unwrap_or(text).iter();
    let number = digits
        .take_while(|c| c.is_ascii_digit())
        .fold(0i64, |n, c| {
            n.saturating_mul(10).saturating_add(i64::from(c - b'0'))
        });
    if text.starts_with(b"-") {
        -number
    } else {
        number
    }
}

/// `DM_AOC_DIR`: the folder with the player's add-on content (`rt-horizon` `host_os`).
pub fn add_on_dir() -> Option<&'static CStr> {
    pn_env_get("DM_AOC_DIR")
}

/// `DM_AOC_OWNED`: 0 for a run without the add-on content.
pub fn add_ons_owned() -> Option<&'static CStr> {
    pn_env_get("DM_AOC_OWNED")
}

/// `DM_UE_MALLOC`: the `ue_malloc` rows of the game's profile (`rt-horizon` `ue_malloc.rs`).
pub fn ue_malloc_rows() -> Option<&'static CStr> {
    pn_env_get("DM_UE_MALLOC")
}

/// `DM_UE_FREE_CHECK=1`, read once: Unreal's heap checks what it frees (`rt-horizon` `ue_malloc/heap.rs`). Asked in a free of the
/// game's, so nothing is allocated here.
pub fn ue_free_check() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        pn_env_get("DM_UE_FREE_CHECK").is_some_and(|v| v.to_bytes().starts_with(b"1"))
    })
}

/// `DM_MII_DB`: the file with the player's own Miis (`rt-horizon` `host_os/mii.rs`).
pub fn mii_db() -> Option<&'static CStr> {
    pn_env_get("DM_MII_DB")
}

/// `DM_TOUCH_LOG`, set to anything and read once: the touch reads and gestures are logged (`rt-horizon` `host_os/touch.rs`).
pub fn touch_log() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| pn_env_get("DM_TOUCH_LOG").is_some())
}

/// What the start says of the companion on the second screen (`rt-companion` `host/runtime.rs`).
pub struct CompanionEnv {
    /// `PN_COMPANION`: `off` looks for no package.
    pub companion: Option<&'static CStr>,
    /// `DM_ROMFS` and `DM_ROMFS_OVERLAY`: the game's RomFS and the mods' folders over it.
    pub romfs: Option<&'static CStr>,
    pub overlay: Option<&'static CStr>,
    /// `DM_PROGRAM_ID`: the program ID the host reports in place of the profile's, in hex.
    pub program_id: Option<&'static CStr>,
    /// `PN_BUILD_ID`: main's whole build ID.
    pub build_id: Option<&'static CStr>,
    /// `DM_AOC_DIR`: the folder of the add-on content.
    pub add_ons: Option<&'static CStr>,
    /// `DM_SAVE`: the first user's save folder.
    pub save: Option<&'static CStr>,
}

pub fn companion_env() -> CompanionEnv {
    CompanionEnv {
        companion: pn_env_get("PN_COMPANION"),
        romfs: pn_env_get("DM_ROMFS"),
        overlay: pn_env_get("DM_ROMFS_OVERLAY"),
        program_id: pn_env_get("DM_PROGRAM_ID"),
        build_id: pn_env_get("PN_BUILD_ID"),
        add_ons: pn_env_get("DM_AOC_DIR"),
        save: pn_env_get("DM_SAVE"),
    }
}

/// `PN_AMIIBO=1`: the player turned amiibo on for this game (`rt-horizon` `host_os/amiibo.rs`).
pub fn amiibo() -> bool {
    pn_env_get("PN_AMIIBO") == Some(c"1")
}

/// `HOME`: the app's files folder.
pub fn home() -> Option<&'static CStr> {
    pn_env_get("HOME")
}

/// `DM_AUDIO_CLOCK`: `own` or `frames`, in place of the profile's `audio_clock` (`rt-companion` `host.rs`).
pub fn audio_clock() -> Option<&'static CStr> {
    pn_env_get("DM_AUDIO_CLOCK").filter(|v| !v.is_empty())
}

/// `DM_COOP`: local wireless over IP, `None` while it is off (unset, empty, `off` or `0`; `rt-horizon` `host_os/coop.rs`).
pub fn coop() -> Option<&'static CStr> {
    pn_env_get("DM_COOP").filter(|v| !matches!(v.to_bytes(), b"" | b"off" | b"0"))
}

/// `DM_NET_LOOPBACK`: 1 for the game's own UDP sockets inside the process (`rt-horizon` `udp_local.rs`).
pub fn net_loopback() -> Option<&'static CStr> {
    pn_env_get("DM_NET_LOOPBACK")
}

/// `DM_COOP_MODS=<16 hex digits>`: the fingerprint of the active gameplay mods and cheats, 0 for none and for anything else.
pub fn coop_mods() -> u64 {
    let digits = pn_env_get("DM_COOP_MODS").map_or(&b""[..], CStr::to_bytes);
    if digits.len() != 16 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return 0;
    }
    std::str::from_utf8(digits).map_or(0, |d| u64::from_str_radix(d, 16).unwrap_or(0))
}

/// `DM_SF_TRACE=1`, read once: every request on a host service session is logged (`rt-horizon` `host_os/sf.rs`).
pub fn sf_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_SF_TRACE") == Some(true))
}

/// `DM_USERS` and `DM_USER`: the console's users and the one the game starts with (`rt-horizon` `host_os/account.rs`).
pub fn users() -> (Option<&'static CStr>, Option<&'static CStr>) {
    (pn_env_get("DM_USERS"), pn_env_get("DM_USER"))
}

/// `DM_USER_IMAGES`: the folder of the users' pictures.
pub fn user_images() -> Option<&'static CStr> {
    pn_env_get("DM_USER_IMAGES").filter(|v| !v.is_empty())
}

/// A number as C's `strtoll` reads it with base 0.
fn strtoll(value: &CStr) -> i64 {
    unsafe extern "C" {
        fn strtoll(text: *const c_char, end: *mut *mut c_char, base: c_int) -> c_longlong;
    }
    // SAFETY: a C string; no end is asked for.
    unsafe { strtoll(value.as_ptr(), ptr::null_mut(), 0) }
}

/// `DM_FIXED_TIME=<seconds>`: the user clock stands there (`rt-horizon` `host_os/time.rs`).
pub fn fixed_time() -> Option<i64> {
    pn_env_get("DM_FIXED_TIME").map(strtoll)
}

/// `DM_TIME_OFFSET=<seconds>`: how far the user clock is off the host's.
pub fn time_offset() -> Option<i64> {
    pn_env_get("DM_TIME_OFFSET").filter(|v| !v.is_empty()).map(strtoll)
}

/// `DM_TIME=YYYY-MM-DDTHH:MM[:SS]`: where the user clock starts.
pub fn start_time() -> Option<&'static CStr> {
    pn_env_get("DM_TIME").filter(|v| !v.is_empty())
}

/// `DM_KBD`: the text the software keyboard answers without a box (`rt-horizon` `host_os/swkbd.rs`).
pub fn keyboard_text() -> Option<&'static CStr> {
    pn_env_get("DM_KBD")
}

/// `DM_TEST_SWKBD_HOLD_MS`: how long the keyboard stays up before it answers with `DM_KBD`'s text, as while a player types.
pub fn keyboard_hold_ms() -> i32 {
    get_var("DM_TEST_SWKBD_HOLD_MS").map_or(0, |v| atoi(&v))
}

/// `DM_TEST_SWKBD_LAG_MS`: how long the keyboard's answer takes to reach the game.
pub fn keyboard_lag_ms() -> i32 {
    get_var("DM_TEST_SWKBD_LAG_MS").map_or(0, |v| atoi(&v))
}

/// `DM_SWKBD_INLINE_DELAY`: the `Calc`s from the inline keyboard's `Appear` to its text, over the profile's `ikb_appear_delay`.
pub fn inline_keyboard_delay() -> Option<i32> {
    get_var("DM_SWKBD_INLINE_DELAY").filter(|v| !v.is_empty()).map(|v| atoi(&v))
}

/// `DM_AUDIO`: a real output (the default), or with 0 a silent sink that takes the game's sound in real time (`rt-horizon`
/// `host_os/audio_out.rs`, as the switches down to `audio_dump`).
pub fn audio_output() -> bool {
    switch("DM_AUDIO") != Some(false)
}

/// `DM_AUDIO_CONCEAL=1`, read once (off by default): the gap of an underrun fades out from the last frame over 3 ms and the data after it
/// fades back in, instead of a step to silence and back, heard as a crackle: a game throttled below 30 fps underran 184 times in 49 minutes.
pub fn audio_conceal() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_AUDIO_CONCEAL") == Some(true))
}

/// `DM_AUDIO_MUTE=1`, read once: the device plays silence, and everything else goes on as it is.
pub fn audio_mute() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_AUDIO_MUTE") == Some(true))
}

/// `DM_AUDIO_FEED`: the feeder ring off or on for any stream; unset, the stream's burst decides.
pub fn audio_feed() -> Option<bool> {
    switch("DM_AUDIO_FEED")
}

/// `DM_DBG_AU_FRAMES`: the frames of the device's buffer.
pub fn audio_buffer_frames() -> Option<i32> {
    get_var("DM_DBG_AU_FRAMES").map(|v| atoi(&v)).filter(|&n| n > 0)
}

/// `DM_AUDIO_STALL_MS`, read once: how long a device may stay without a callback before the silent sink stands in for it, in ns.
pub fn audio_stall_ns() -> u64 {
    static NS: OnceLock<u64> = OnceLock::new();
    *NS.get_or_init(|| {
        let ms = get_var("DM_AUDIO_STALL_MS").map_or(0, |v| atoi(&v));
        (if ms > 0 { ms as u64 } else { 3000 }) * 1_000_000
    })
}

/// `DM_AUDIO_DEPTH=1`, read once (off by default): the in-process renderer keeps as many blocks in flight as the depth rule says.
pub fn audio_depth() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_AUDIO_DEPTH") == Some(true))
}

/// `DM_AUDIO_DUMP`: the file that gets every PCM block a game appends.
pub fn audio_dump() -> Option<String> {
    get_var("DM_AUDIO_DUMP")
}

/// `DM_AUDREN_WAIT`, read once: how a held update of the audio renderer gets its frame (`rt-horizon` `host_os/audio_renderer.rs`, as the two
/// switches below). -1 when it is not set; 1 waits for the render thread's frame first; 0, or anything that is no number, does not.
pub fn audren_wait() -> i32 {
    static WAIT: OnceLock<i32> = OnceLock::new();
    *WAIT.get_or_init(|| switch("DM_AUDREN_WAIT").map_or(-1, i32::from))
}

/// `DM_AUDREN_BOOST=1`, read once (off by default): an update of the audio renderer runs at the render thread's priority.
pub fn audren_boost() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch("DM_AUDREN_BOOST") == Some(true))
}

/// `DM_AUDREN_TRACE`, set to anything and read once: a line for each of a renderer's first 200 updates.
pub fn audren_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| get_var("DM_AUDREN_TRACE").is_some())
}

/// `DM_AVC_REORDER_AUTO`: 0 leaves an H.264 stream the reorder bound its SPS gives (`rt-horizon` `movie_avc`); else the host measures it.
pub fn avc_reorder_auto() -> bool {
    pn_env_get("DM_AVC_REORDER_AUTO").is_none_or(|v| !v.to_bytes().starts_with(b"0"))
}

/// `DM_MOVIE_RGBA_NEON=0`, read once: a movie's picture goes to RGBA a pixel at a time (`rt-horizon` `movie_convert.rs`).
pub fn movie_rgba_neon() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        pn_env_get("DM_MOVIE_RGBA_NEON").is_none_or(|v| !v.to_bytes().starts_with(b"0"))
    })
}

/// `DM_AV1_DAV1D`: which decoder AV1 movies get (`rt-horizon` `av1_decoder.rs`).
pub fn av1_dav1d() -> Option<&'static CStr> {
    pn_env_get("DM_AV1_DAV1D")
}

/// `DM_DAV1D_THREADS`.
pub fn dav1d_threads() -> Option<i32> {
    get_var("DM_DAV1D_THREADS").filter(|v| !v.is_empty()).map(|v| atoi(&v))
}

/// `DM_DAV1D_FRAME_DELAY`: the frames dav1d has in flight.
pub fn dav1d_frame_delay() -> Option<i32> {
    get_var("DM_DAV1D_FRAME_DELAY").filter(|v| !v.is_empty()).map(|v| atoi(&v))
}

/// `DM_AV1_MC_FAIL`, a diagnostic: the packet of each stream at which the hardware decoder is taken as failed; 0 for none.
pub fn av1_fail_at() -> u64 {
    pn_env_get("DM_AV1_MC_FAIL").map_or(0, |v| strtoll(v) as u64)
}

/// `DM_CODEC_STATS`, read once: a line every 5 s of where a movie's pictures lose time (`rt-horizon` `host_os/codec_video.rs`).
pub fn codec_stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| get_var("DM_CODEC_STATS").is_some_and(|v| !v.is_empty() && !v.starts_with('0')))
}

/// `DM_CODEC_THREAD=0`: a movie's packets decode on the thread that submits them.
pub fn codec_thread() -> bool {
    get_var("DM_CODEC_THREAD").is_none_or(|v| !v.starts_with('0'))
}

/// `DM_MOVIE_TRACE`, read once: every call of a movie decoder in the log (`rt-horizon` `host_os/movie.rs`).
pub fn movie_trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| pn_env_get("DM_MOVIE_TRACE").is_some())
}

/// `DM_MOVIE_SKIP`, a diagnostic: ends every movie after 4 packets (`all`: 2), or those of the session's second decoder and later (`1`: 1).
pub fn movie_skip() -> u8 {
    match get_var("DM_MOVIE_SKIP").as_deref() {
        Some("all") => 2,
        Some("1") => 1,
        _ => 0,
    }
}

/// `DM_SHARED_FONT`, `DM_SHARED_FONT_EXT`, `DM_FONT_DIR`: the player's fonts for the console's shared ones (`rt-horizon`
/// `host_os/shared_font.rs`), `None` where one is not set or empty.
pub struct FontEnv {
    pub standard: Option<&'static CStr>,
    pub extension: Option<&'static CStr>,
    pub folder: Option<&'static CStr>,
}

pub fn fonts() -> FontEnv {
    let path = |v: Option<&'static CStr>| v.filter(|v| !v.is_empty());
    FontEnv {
        standard: path(pn_env_get("DM_SHARED_FONT")),
        extension: path(pn_env_get("DM_SHARED_FONT_EXT")),
        folder: path(pn_env_get("DM_FONT_DIR")),
    }
}

/// `DM_VSYNC_HZ`: the rate of the display's vsync event (`rt-horizon` `host_os/vsync.rs`); 60 for one that is not above 0.
pub fn vsync_hz() -> Option<f64> {
    let hz = pn_env_get("DM_VSYNC_HZ").map(atof)?;
    Some(if hz > 0.0 { hz } else { 60.0 })
}

/// A number as C's `atof` reads it: 0 for text that begins with none.
fn atof(value: &CStr) -> f64 {
    unsafe extern "C" {
        fn atof(text: *const c_char) -> f64;
    }
    // SAFETY: a C string.
    unsafe { atof(value.as_ptr()) }
}

/// A switch's whole number in the environment the game was started with, `None` when it is not set.
fn whole(key: &str) -> Option<i32> {
    pn_env_get(key).map(|v| atoi(&v.to_string_lossy()))
}

/// `DM_OPMODE`: the operation mode at the start, 0 handheld and 1 docked, over the profile's (`rt-horizon` `host_os/oe.rs`, as the switches down
/// to `language_tag`).
pub fn operation_mode() -> Option<i32> {
    whole("DM_OPMODE")
}

/// `DM_GRAPHICS_SCALE`: 0, 1 or 2 for a Switch 2 game's graphics scale in every operation mode.
pub fn graphics_scale() -> Option<&'static CStr> {
    pn_env_get("DM_GRAPHICS_SCALE")
}

/// `DM_LAUNCH_PARAM`: the file with what the program before this one handed over, `None` for none.
pub fn launch_parameter() -> Option<&'static CStr> {
    pn_env_get("DM_LAUNCH_PARAM").filter(|v| !matches!(v.to_bytes(), b"" | b"none"))
}

/// `DM_PREV_PROGRAM`: the index of the program that started this one.
pub fn previous_program() -> Option<i32> {
    pn_env_get("DM_PREV_PROGRAM")
        .filter(|v| !v.is_empty())
        .map(|v| atoi(&v.to_string_lossy()))
}

/// `DM_OE_SCRIPT`: changes of the console's state at given times.
pub fn oe_script() -> Option<&'static CStr> {
    pn_env_get("DM_OE_SCRIPT")
}

/// `DM_LANG`: the language the game is given.
pub fn language_tag() -> Option<&'static CStr> {
    pn_env_get("DM_LANG").filter(|v| !v.is_empty())
}

/// `DM_FPS_TARGET`, and its text for the log (`rt-horizon` `host_os/fps_lock.rs`, as the switches down to `frostbite_settings`).
pub fn fps_target() -> Option<(i32, &'static CStr)> {
    let text = pn_env_get("DM_FPS_TARGET")?;
    Some((atoi(&text.to_string_lossy()), text))
}

/// `DM_FPS_LIMIT`: the host's frame limiter; 0 none, 1 Auto.
pub fn fps_limit() -> Option<i32> {
    whole("DM_FPS_LIMIT")
}

/// `DM_FPS_DECOUPLE`: the game's speed follows its measured frame rate; off for 0.
pub fn fps_decoupled() -> bool {
    whole("DM_FPS_DECOUPLE") != Some(0)
}

/// `DM_FPS_HOLD60`: one step of a framework a frame, also after a long one.
pub fn fps_hold_60() -> bool {
    whole("DM_FPS_HOLD60").is_some_and(|v| v > 0)
}

/// `DM_FPS_LOCK_ROWS`: where the profile says a main keeps its frame rate limits.
pub fn fps_lock_rows() -> Option<&'static CStr> {
    pn_env_get("DM_FPS_LOCK_ROWS")
}

/// `DM_FPSLOCKER`: the reviewed memory rows.
pub fn fps_memory_rows() -> Option<&'static CStr> {
    pn_env_get("DM_FPSLOCKER").filter(|v| !v.is_empty())
}

/// `DM_DRS_FLOOR_ROWS`: the profile's floor of a game's dynamic resolution.
pub fn drs_floor_rows() -> Option<&'static CStr> {
    pn_env_get("DM_DRS_FLOOR_ROWS")
}

/// `DM_DYNAMIC_RESOLUTION`: 1 keeps the game's own dynamic resolution, 0 full resolution.
pub fn dynamic_resolution() -> Option<&'static CStr> {
    pn_env_get("DM_DYNAMIC_RESOLUTION")
}

/// Whether `DM_FB_SET` has settings of Frostbite's (rt-memory `fb_set.rs` reads them).
pub fn frostbite_settings() -> bool {
    pn_env_get("DM_FB_SET").is_some_and(|v| !v.is_empty())
}

/// `DM_KEYS`: scripted input, or `@<file>` with it (`rt-horizon` `host_os/hid/keys.rs`).
pub fn input_script() -> Option<&'static CStr> {
    pn_env_get("DM_KEYS").filter(|v| !v.is_empty())
}

/// `DM_REC`: the file player 1's input is recorded to (`host_os/hid/record.rs`).
pub fn input_record() -> Option<&'static CStr> {
    pn_env_get("DM_REC").filter(|v| !v.is_empty())
}

/// `DM_CTL`: the file whose new lines drive the game (`host_os/hid/control.rs`).
pub fn control_file() -> Option<&'static CStr> {
    pn_env_get("DM_CTL").filter(|v| !v.is_empty())
}

/// `DM_RUMBLE_LOG`, asked at each use: what a game sends to the motors, in the log.
pub fn rumble_log() -> bool {
    pn_env_get("DM_RUMBLE_LOG").is_some()
}

/// The switches of the motion sensors (`host_os/hid/motion.rs`).
pub struct Motion {
    /// `DM_MOTION`: off for 0.
    pub off: bool,
    /// `DM_MOTION_AXES`: a controller's axes in the Switch's frame, "x,-z,y".
    pub axes: Option<&'static CStr>,
    /// `DM_MOTION_ACC_SIGN` below 0: its acceleration points the other way.
    pub acceleration_turned: bool,
    /// `DM_MOTION_SENS`: what the phone's rotation rates are multiplied by at the start.
    pub sensitivity: Option<f32>,
    /// `DM_MOTION_LOG`.
    pub log: bool,
    /// `DM_PHONE_MOTION`: the phone's own sensors never (0), always (1) or when no controller has any (-1, `auto`).
    pub phone: i32,
}

pub fn motion() -> Motion {
    let number = |key| pn_env_get(key).map(atof);
    Motion {
        off: whole("DM_MOTION") == Some(0),
        axes: pn_env_get("DM_MOTION_AXES"),
        acceleration_turned: number("DM_MOTION_ACC_SIGN").is_some_and(|sign| sign < 0.0),
        sensitivity: number("DM_MOTION_SENS")
            .filter(|v| *v > 0.0)
            .map(|v| v as f32),
        log: whole("DM_MOTION_LOG").is_some_and(|on| on != 0),
        phone: match pn_env_get("DM_PHONE_MOTION") {
            Some(v) if v != c"auto" => i32::from(whole("DM_PHONE_MOTION") != Some(0)),
            _ => -1,
        },
    }
}

/// `DM_PAD_MAP`: the launcher's button mapping (`rt-horizon` `host_os/launcher/`, as the switches down to `rumble`).
pub fn pad_map() -> Option<&'static CStr> {
    pn_env_get("DM_PAD_MAP").filter(|v| !v.is_empty())
}

/// `DM_PAD_DEADZONE`: a gamepad's radial dead zone, 0 to 0.9.
pub fn pad_dead_zone() -> f32 {
    pn_env_get("DM_PAD_DEADZONE").map_or(0.1, |v| atof(v) as f32)
}

/// `DM_PAD_ANTI_DEADZONE`: "<left>,<right>", or one number for both sticks.
pub fn pad_anti_dead_zone() -> Option<&'static CStr> {
    pn_env_get("DM_PAD_ANTI_DEADZONE").filter(|v| !v.is_empty())
}

/// `DM_PAD_LABELLED`: 1 all four face buttons by label, 2 A and B by label.
pub fn pad_labelled() -> Option<i32> {
    whole("DM_PAD_LABELLED")
}

/// Whether the controllers' own motion sensors are off: `DM_MOTION=0` or `DM_PAD_MOTION=0`.
pub fn pad_motion_off() -> bool {
    ["DM_MOTION", "DM_PAD_MOTION"]
        .iter()
        .any(|key| pn_env_get(key) == Some(c"0"))
}

/// Whether the phone's gyroscope is off: `DM_MOTION=0` or `DM_PHONE_MOTION=0`.
pub fn phone_motion_off() -> bool {
    ["DM_MOTION", "DM_PHONE_MOTION"]
        .iter()
        .any(|key| pn_env_get(key) == Some(c"0"))
}

/// `DM_SHAKE_G`: how hard the phone is shaken for a shake, in G.
pub fn shake_threshold() -> f32 {
    pn_env_get("DM_SHAKE_G")
        .map(atof)
        .filter(|v| *v > 0.0)
        .map_or(1.5, |v| v as f32)
}

/// `DM_TOUCH_LOG` as it is now: the launcher may change it with the game's environment.
pub fn touch_controls_log() -> bool {
    pn_env_get("DM_TOUCH_LOG").is_some()
}

/// `DM_RUMBLE_GAIN`, 0 to 3, and whether rumble is on (`DM_RUMBLE`; off for 0).
pub fn rumble() -> (f32, bool) {
    let gain = pn_env_get("DM_RUMBLE_GAIN").map(|v| atof(v) as f32);
    let gain = gain
        .filter(|v| v.is_finite())
        .map_or(1.0, |v| v.clamp(0.0, 3.0));
    (gain, whole("DM_RUMBLE") != Some(0))
}

/// `DM_FPS_AUTO_RATES`, read once: the rates below 60 at which the game runs right, as the profile has them ("30,40" or
/// "30-60"), each from and to. Empty: none is known, and the frame rate "Auto" leaves 60 alone.
pub fn auto_rates() -> &'static [(u32, u32)] {
    static RATES: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    RATES.get_or_init(|| rate_list(&get_var("DM_FPS_AUTO_RATES").unwrap_or_default()))
}

fn rate_list(text: &str) -> Vec<(u32, u32)> {
    let one = |part: &str| {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        Some((from.trim().parse().ok()?, to.trim().parse().ok()?))
    };
    text.split(',').filter_map(one).collect()
}

#[test]
fn a_list_of_rates() {
    assert_eq!(rate_list("30, 40,45-60"), [(30, 30), (40, 40), (45, 60)]);
    assert_eq!(rate_list("30,x,,-,4-"), [(30, 30)]);
    assert!(rate_list("").is_empty());
}

/// Returns a NUL-terminated pointer to the snapshot value for `key`, or `NULL` if unset.
///
/// The returned pointer stays valid for the lifetime of the process and must never be freed.
///
/// # Safety
///
/// `key` must be either null or a valid, NUL-terminated UTF-8 string pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_env_get(key: *const c_char) -> *const c_char {
    if key.is_null() {
        return ptr::null();
    }
    let Ok(k) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return ptr::null();
    };
    if k.is_empty() {
        return ptr::null();
    }
    let Ok(guard) = global_store().read() else {
        return ptr::null();
    };
    guard.get_ptr(k)
}

/// Sets or clears (`val == NULL`) an explicit override for `key` inside the snapshot store.
///
/// # Safety
///
/// `key` must be null or a valid NUL-terminated C string; `val` must be null or a valid
/// NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_env_set_override(key: *const c_char, val: *const c_char) {
    if key.is_null() {
        return;
    }
    let Ok(k) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return;
    };
    if k.is_empty() {
        return;
    }
    let ovr = if val.is_null() {
        None
    } else {
        Some(
            unsafe { CStr::from_ptr(val) }
                .to_string_lossy()
                .into_owned(),
        )
    };
    if let Ok(mut guard) = global_store().write() {
        guard.set_override(k, ovr.as_deref());
    }
    if matches!(k, "DM_VK_OQ_COND" | "DM_VK_OQ_AUTO" | "TU_OQ_WFI") {
        let _ = std::panic::catch_unwind(crate::parse::refresh_cached_oq_env);
    }
}

/// Resolves `DM_VK_PREWARM_PICK` with `auto_strong` semantics: when unset, empty, or set to
/// `"auto_strong"`, the prewarm pick turns on only under RAM Saver Strong (`DM_VK_RAM_SAVER=2`).
/// Invalid non-boolean strings safely return `false`.
pub fn parse_prewarm_pick(raw: Option<&str>, ram_saver: Option<&str>) -> bool {
    use crate::parse::parse_c_i32;
    let is_strong = ram_saver.and_then(parse_c_i32) == Some(2);
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return is_strong;
    };
    if trimmed.eq_ignore_ascii_case("auto_strong") {
        return is_strong;
    }
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "1" | "true" | "on" | "yes"
    )
}

/// Read the prewarm policy once when opening the list or planning a run.
pub fn prewarm_policy() -> (bool, u32, u32) {
    use crate::parse::parse_c_i32;
    let enabled = parse_prewarm_pick(
        get_var("DM_VK_PREWARM_PICK").as_deref(),
        get_var("DM_VK_RAM_SAVER").as_deref(),
    );
    let number = |key| get_var(key).as_deref().and_then(parse_c_i32);
    let percent = number("DM_VK_RAM_SAVER_PREWARM_PCT")
        .filter(|&v| v >= 0)
        .unwrap_or(12)
        .min(100);
    let ms = number("DM_VK_RAM_SAVER_PREWARM_MS").unwrap_or(50).max(0);
    (enabled, percent as u32, ms as u32)
}

#[test]
fn prewarm_pick_auto_strong_respects_ram_saver_and_overrides() {
    assert!(!parse_prewarm_pick(None, None));
    assert!(!parse_prewarm_pick(None, Some("0")));
    assert!(!parse_prewarm_pick(None, Some("1")));
    assert!(parse_prewarm_pick(None, Some("2")));
    assert!(!parse_prewarm_pick(Some("auto_strong"), Some("1")));
    assert!(parse_prewarm_pick(Some("AUTO_STRONG"), Some("2")));
    assert!(parse_prewarm_pick(Some("1"), Some("0")));
    assert!(!parse_prewarm_pick(Some("0"), Some("2")));
    assert!(!parse_prewarm_pick(Some("invalid"), Some("2")));
    assert!(!parse_prewarm_pick(Some("2"), Some("2")));
}

/// Read once when opening the graphics pipelines. Mode 2 verifies hits against the full table.
pub fn pipe_fast() -> i32 {
    pipe_fast_mode(get_var("DM_VK_PIPE_FAST").as_deref())
}

fn pipe_fast_mode(value: Option<&str>) -> i32 {
    value
        .and_then(crate::parse::parse_c_i32)
        .unwrap_or(0)
        .clamp(0, 2)
}

#[test]
fn pipe_fast_is_opt_in() {
    assert_eq!(pipe_fast_mode(None), 0);
    for (value, mode) in [
        ("bad", 0),
        ("-1", 0),
        ("0", 0),
        ("1", 1),
        ("2", 2),
        ("3", 2),
    ] {
        assert_eq!(pipe_fast_mode(Some(value)), mode);
    }
}

/// Restart-only size override for the blocks shared by Vulkan images.
pub fn imgmem_block_mb() -> i32 {
    static MB: OnceLock<i32> = OnceLock::new();
    *MB.get_or_init(|| get_var("DM_VK_IMGMEM_BLOCK_MB").map_or(0, |v| atoi(&v).max(0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn env_store_override_clear_and_pointer_stability() {
        pn_rt_env_init();
        let k = CString::new("PN_TEST_ENV_STORE_KEY").unwrap();
        let v1 = CString::new("alpha_value").unwrap();
        let v2 = CString::new("beta_value").unwrap();

        unsafe {
            pn_rt_env_set_override(k.as_ptr(), ptr::null());
            assert!(pn_rt_env_get(k.as_ptr()).is_null());

            pn_rt_env_set_override(k.as_ptr(), v1.as_ptr());
            let p1 = pn_rt_env_get(k.as_ptr());
            assert!(!p1.is_null());
            assert_eq!(CStr::from_ptr(p1).to_str().unwrap(), "alpha_value");

            pn_rt_env_set_override(k.as_ptr(), v2.as_ptr());
            let p2 = pn_rt_env_get(k.as_ptr());
            assert!(!p2.is_null());
            assert_eq!(CStr::from_ptr(p2).to_str().unwrap(), "beta_value");
            // Pointer returned before override update must remain valid and unchanged.
            assert_eq!(CStr::from_ptr(p1).to_str().unwrap(), "alpha_value");

            pn_rt_env_refresh();
            let p2_after_refresh = pn_rt_env_get(k.as_ptr());
            assert_eq!(
                CStr::from_ptr(p2_after_refresh).to_str().unwrap(),
                "beta_value"
            );

            pn_rt_env_set_override(k.as_ptr(), ptr::null());
            assert!(pn_rt_env_get(k.as_ptr()).is_null());
            assert_eq!(CStr::from_ptr(p1).to_str().unwrap(), "alpha_value");
        }
    }

    #[test]
    fn env_store_handles_null_and_empty_safely() {
        let empty = CString::new("").unwrap();
        unsafe {
            assert!(pn_rt_env_get(ptr::null()).is_null());
            assert!(pn_rt_env_get(empty.as_ptr()).is_null());
            pn_rt_env_set_override(ptr::null(), empty.as_ptr());
            pn_rt_env_set_override(empty.as_ptr(), empty.as_ptr());
        }
    }
}
