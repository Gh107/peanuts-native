// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Virtual amiibo / `nn::nfp` device state machine, app descriptor parser, info-struct
//! packers, per-access-ID application area store, bounded write queue, and app status
//! formatting (`engine/peanuts/peanuts_amiibo.c`).
//!
//! The `PN_FORCE` hooks, mutex and condition variables, helper thread, atomic file writes,
//! system event signalling, and Android JNI wrappers stay in `engine/peanuts/peanuts_amiibo.c`.

use std::collections::VecDeque;
use std::ffi::{CStr, c_char};
use std::fmt::Write as _;
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// Size of an `nn::nfp` application area in bytes.
pub const PN_AMIIBO_AREA_SIZE: usize = 0xd8;
/// Maximum number of per-access-ID application areas kept on one virtual tag.
pub const PN_AMIIBO_MAX_AREAS: usize = 16;
/// Maximum number of pending writes queued for the helper thread.
pub const PN_AMIIBO_MAX_WRITES: usize = 8;
/// Delay before a tag placed in advance is found after `StartDetection` (0.3 s).
pub const PN_AMIIBO_FIND_NS: u64 = 300_000_000;
/// Delay before an unmounted tag leaves the stand on its own (1.0 s).
pub const PN_AMIIBO_LIFT_NS: u64 = 1_000_000_000;
/// Virtual NFC device handle ID (`'NFP0'`).
pub const PN_AMIIBO_DEVICE_ID: u32 = 0x4e46_5030;

/// `nn::nfp::DeviceState` values.
pub const PN_AMIIBO_STATE_INIT: i32 = 0;
pub const PN_AMIIBO_STATE_SEARCH: i32 = 1;
pub const PN_AMIIBO_STATE_FOUND: i32 = 2;
pub const PN_AMIIBO_STATE_REMOVED: i32 = 3;
pub const PN_AMIIBO_STATE_MOUNTED: i32 = 4;

/// `nn::nfp::MountTarget` flags.
pub const PN_AMIIBO_MOUNT_ROM: i32 = 1;
pub const PN_AMIIBO_MOUNT_RAM: i32 = 2;

/// Packed sizes of the `nn::nfp` info structures.
pub const PN_AMIIBO_TAG_INFO_SIZE: usize = 0x58;
pub const PN_AMIIBO_MODEL_INFO_SIZE: usize = 0x40;
pub const PN_AMIIBO_COMMON_INFO_SIZE: usize = 0x40;
pub const PN_AMIIBO_REGISTER_INFO_SIZE: usize = 0x100;

/// Module 115 (`nfp`) result codes: `115 | (desc << 9)`.
pub const PN_AMIIBO_RES_OK: u32 = 0;
pub const PN_AMIIBO_RES_WRONG_SIZE: u32 = 115 | (68 << 9);
pub const PN_AMIIBO_RES_WRONG_STATE: u32 = 115 | (73 << 9);
pub const PN_AMIIBO_RES_TAG_GONE: u32 = 115 | (97 << 9);
pub const PN_AMIIBO_RES_AREA_NONE: u32 = 115 | (128 << 9);
pub const PN_AMIIBO_RES_AREA_EXISTS: u32 = 115 | (168 << 9);

const KEY_CAP: usize = 96;
const DIR_CAP: usize = 512;
const TITLE_CAP: usize = 17;
const NAME_CAP: usize = 41;
const MII_SIZE: usize = 0x58;
const AREAS_NOTE_CAP: usize = 176;

/// Calendar date as packed into `nn::nfp::CommonInfo` and `nn::nfp::RegisterInfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAmiiboDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

/// One queued write for the C helper thread (`area-<access>.bin`, `.title`, `common.txt`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnAmiiboWrite {
    pub dir: [c_char; 512],
    pub title: [c_char; 17],
    pub access: u32,
    pub data: [u8; PN_AMIIBO_AREA_SIZE],
    pub writes: u16,
    pub written: PnAmiiboDate,
}

/// Outcome of placing an amiibo description onto the stand.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnAmiiboPlaceResult {
    /// 0: incomplete/bad description; 1: found at once (game was searching); 2: ready for next search.
    pub result: i32,
    pub activate: bool,
    pub deactivate: bool,
    pub dropped_dirty: bool,
    pub key: [c_char; 96],
    pub areas_note: [c_char; 176],
}

/// Outcome of lifting the tag off the stand (`remove`, `StopDetection`, `Finalize`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAmiiboLiftResult {
    pub deactivate: bool,
    pub dropped_dirty: bool,
}

/// Outcome of one helper-thread tick at `now_ns`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAmiiboTickResult {
    pub activate: bool,
    pub deactivate: bool,
    pub dropped_dirty: bool,
    pub has_write: bool,
    pub more_writes: bool,
    pub next_deadline_ns: u64,
}

/// Outcome of a `Flush`, `CreateApplicationArea`, or `RecreateApplicationArea` write-queue push.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAmiiboWriteFlags {
    pub queued: bool,
    pub dropped_oldest: bool,
}

const _: () = {
    assert!(size_of::<PnAmiiboDate>() == 4);
    assert!(offset_of!(PnAmiiboDate, year) == 0);
    assert!(offset_of!(PnAmiiboDate, month) == 2);
    assert!(offset_of!(PnAmiiboDate, day) == 3);
    assert!(PN_AMIIBO_TAG_INFO_SIZE == 0x58);
    assert!(PN_AMIIBO_MODEL_INFO_SIZE == 0x40);
    assert!(PN_AMIIBO_COMMON_INFO_SIZE == 0x40);
    assert!(PN_AMIIBO_REGISTER_INFO_SIZE == 0x100);
};

impl Default for PnAmiiboWrite {
    fn default() -> Self {
        Self {
            dir: [0; DIR_CAP],
            title: [0; TITLE_CAP],
            access: 0,
            data: [0; PN_AMIIBO_AREA_SIZE],
            writes: 0,
            written: PnAmiiboDate::default(),
        }
    }
}

impl Default for PnAmiiboPlaceResult {
    fn default() -> Self {
        Self {
            result: 0,
            activate: false,
            deactivate: false,
            dropped_dirty: false,
            key: [0; KEY_CAP],
            areas_note: [0; AREAS_NOTE_CAP],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Area {
    access: u32,
    data: [u8; PN_AMIIBO_AREA_SIZE],
}

#[derive(Clone, Debug)]
struct Tag {
    key: Vec<u8>,
    dir: Vec<u8>,
    title: Vec<u8>,
    name: Vec<u8>,
    id: [u8; 8],
    uid: [u8; 7],
    mii: [u8; MII_SIZE],
    created: PnAmiiboDate,
    written: PnAmiiboDate,
    today: PnAmiiboDate,
    writes: u16,
    areas: Vec<Area>,
}

impl Default for Tag {
    fn default() -> Self {
        Self {
            key: Vec::new(),
            dir: Vec::new(),
            title: Vec::new(),
            name: Vec::new(),
            id: [0; 8],
            uid: [0; 7],
            mii: [0; MII_SIZE],
            created: PnAmiiboDate::default(),
            written: PnAmiiboDate::default(),
            today: PnAmiiboDate::default(),
            writes: 0,
            areas: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct WriteItem {
    dir: Vec<u8>,
    title: Vec<u8>,
    access: u32,
    data: [u8; PN_AMIIBO_AREA_SIZE],
    writes: u16,
    written: PnAmiiboDate,
}

impl WriteItem {
    fn to_c(&self) -> PnAmiiboWrite {
        let mut out = PnAmiiboWrite {
            access: self.access,
            data: self.data,
            writes: self.writes,
            written: self.written,
            ..PnAmiiboWrite::default()
        };
        copy_cstr(&mut out.dir, &self.dir);
        copy_cstr(&mut out.title, &self.title);
        out
    }
}

fn copy_cstr<const N: usize>(dst: &mut [c_char; N], src: &[u8]) {
    dst.fill(0);
    if N == 0 {
        return;
    }
    let n = src.len().min(N - 1);
    for (d, &b) in dst[..n].iter_mut().zip(&src[..n]) {
        *d = b as c_char;
    }
}

fn trunc_bytes(src: &[u8], max_len: usize) -> Vec<u8> {
    src[..src.len().min(max_len)].to_vec()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn unhex_exact(src: &[u8], out: &mut [u8]) -> bool {
    if src.len() != out.len() * 2 {
        return false;
    }
    for (i, dst) in out.iter_mut().enumerate() {
        let (Some(hi), Some(lo)) = (hex_val(src[2 * i]), hex_val(src[2 * i + 1])) else {
            return false;
        };
        *dst = (hi << 4) | lo;
    }
    true
}

/// Parses `YYYY-MM-DD` matching C's `sscanf(buf, "%4u-%2u-%2u", ...)` with `len < 16`.
fn parse_date(bytes: &[u8]) -> Option<PnAmiiboDate> {
    if bytes.len() >= 16 {
        return None;
    }
    let mut i = 0;
    let parse_uint = |i: &mut usize, max_width: usize| -> Option<u32> {
        while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
            *i += 1;
        }
        let mut width = 0;
        let mut neg = false;
        if *i < bytes.len() && width < max_width && (bytes[*i] == b'+' || bytes[*i] == b'-') {
            neg = bytes[*i] == b'-';
            *i += 1;
            width += 1;
        }
        let mut digits = 0;
        let mut val: u32 = 0;
        while *i < bytes.len() && width < max_width && bytes[*i].is_ascii_digit() {
            val = val.wrapping_mul(10).wrapping_add((bytes[*i] - b'0') as u32);
            *i += 1;
            width += 1;
            digits += 1;
        }
        if digits == 0 {
            return None;
        }
        Some(if neg { 0u32.wrapping_sub(val) } else { val })
    };
    let y = parse_uint(&mut i, 4)?;
    if bytes.get(i) != Some(&b'-') {
        return None;
    }
    i += 1;
    let m = parse_uint(&mut i, 2)?;
    if bytes.get(i) != Some(&b'-') {
        return None;
    }
    i += 1;
    let d = parse_uint(&mut i, 2)?;
    if !(2000..=2099).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(PnAmiiboDate {
        year: y as u16,
        month: m as u8,
        day: d as u8,
    })
}

/// Parses `writes` matching C's `char b[8]; copy(b, 8, v, vl); (uint16_t)strtoul(b, NULL, 10)`.
fn parse_writes(bytes: &[u8]) -> u16 {
    let s = &bytes[..bytes.len().min(7)];
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut val: u64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        val = val.wrapping_mul(10).wrapping_add((s[i] - b'0') as u64);
        i += 1;
    }
    if neg {
        0u64.wrapping_sub(val) as u16
    } else {
        val as u16
    }
}

/// Parses `key=value` lines describing an amiibo; returns `None` when `id`, `uid`, `mii`, or `dir`
/// is missing or invalid (`need != 15`).
fn parse_desc(desc: &[u8]) -> Option<Tag> {
    let mut tag = Tag::default();
    let mut need: u32 = 0;

    for line in desc.split(|&b| b == b'\n') {
        let Some(eq) = line.iter().position(|&b| b == b'=') else {
            continue;
        };
        let key = &line[..eq];
        let val = &line[eq + 1..];
        match key {
            b"key" => tag.key = trunc_bytes(val, KEY_CAP - 1),
            b"id" => {
                let mut tmp = [0u8; 8];
                if unhex_exact(val, &mut tmp) {
                    tag.id = tmp;
                    need |= 1;
                }
            }
            b"uid" => {
                let mut tmp = [0u8; 7];
                if unhex_exact(val, &mut tmp) {
                    tag.uid = tmp;
                    need |= 2;
                }
            }
            b"mii" => {
                let mut tmp = [0u8; MII_SIZE];
                if unhex_exact(val, &mut tmp) {
                    tag.mii = tmp;
                    need |= 4;
                }
            }
            b"dir" => {
                tag.dir = trunc_bytes(val, DIR_CAP - 1);
                if !val.is_empty() && val.len() < DIR_CAP {
                    need |= 8;
                }
            }
            b"name" => tag.name = trunc_bytes(val, NAME_CAP - 1),
            b"title" => tag.title = trunc_bytes(val, TITLE_CAP - 1),
            b"created" => {
                if let Some(d) = parse_date(val) {
                    tag.created = d;
                }
            }
            b"written" => {
                if let Some(d) = parse_date(val) {
                    tag.written = d;
                }
            }
            b"today" => {
                if let Some(d) = parse_date(val) {
                    tag.today = d;
                }
            }
            b"writes" => tag.writes = parse_writes(val),
            b"area" if val.len() > 9 && val[8] == b':' && tag.areas.len() < PN_AMIIBO_MAX_AREAS => {
                let dl = val.len() - 9;
                let mut acc = [0u8; 4];
                let mut data = [0u8; PN_AMIIBO_AREA_SIZE];
                if dl % 2 == 0
                    && dl / 2 <= PN_AMIIBO_AREA_SIZE
                    && unhex_exact(&val[..8], &mut acc)
                    && unhex_exact(&val[9..], &mut data[..dl / 2])
                {
                    tag.areas.push(Area {
                        access: u32::from_be_bytes(acc),
                        data,
                    });
                }
            }
            _ => {}
        }
    }

    if tag.today.year == 0 {
        tag.today = if tag.written.year != 0 {
            tag.written
        } else {
            PnAmiiboDate {
                year: 2026,
                month: 1,
                day: 1,
            }
        };
    }
    if tag.created.year == 0 {
        tag.created = tag.today;
    }
    if tag.written.year == 0 {
        tag.written = tag.created;
    }

    (need == 15).then_some(tag)
}

impl Tag {
    fn area_of(&self, access: u32) -> Option<usize> {
        self.areas.iter().position(|a| a.access == access)
    }

    fn format_areas_note(&self) -> String {
        if self.areas.is_empty() {
            return "no game data on it".to_owned();
        }
        let mut s = String::from("game data on it:");
        for area in &self.areas {
            let _ = write!(s, " {:08x}", area.access);
        }
        s
    }

    fn pack_tag_info(&self) -> [u8; PN_AMIIBO_TAG_INFO_SIZE] {
        let mut out = [0u8; PN_AMIIBO_TAG_INFO_SIZE];
        out[0..7].copy_from_slice(&self.uid);
        out[10] = 7;
        // NFC-A (1), type 2 / NTAG215 (2)
        out[0x20..0x24].copy_from_slice(&1u32.to_le_bytes());
        out[0x24..0x28].copy_from_slice(&2u32.to_le_bytes());
        out
    }

    fn pack_model_info(&self) -> [u8; PN_AMIIBO_MODEL_INFO_SIZE] {
        let mut out = [0u8; PN_AMIIBO_MODEL_INFO_SIZE];
        // The game and character ID as the ID holds it (big-endian bytes)
        out[0] = self.id[0];
        out[1] = self.id[1];
        out[2] = self.id[2];
        out[3] = self.id[3];
        let number = ((self.id[4] as u16) << 8) | (self.id[5] as u16);
        out[4..6].copy_from_slice(&number.to_le_bytes());
        out[6] = self.id[6];
        out
    }

    fn pack_common_info(&self) -> [u8; PN_AMIIBO_COMMON_INFO_SIZE] {
        let mut out = [0u8; PN_AMIIBO_COMMON_INFO_SIZE];
        out[0..2].copy_from_slice(&self.written.year.to_le_bytes());
        out[2] = self.written.month;
        out[3] = self.written.day;
        out[4..6].copy_from_slice(&self.writes.to_le_bytes());
        out[8..12].copy_from_slice(&(PN_AMIIBO_AREA_SIZE as u32).to_le_bytes());
        out
    }

    fn pack_register_info(&self) -> [u8; PN_AMIIBO_REGISTER_INFO_SIZE] {
        let mut out = [0u8; PN_AMIIBO_REGISTER_INFO_SIZE];
        out[0..MII_SIZE].copy_from_slice(&self.mii);
        out[0x58..0x5a].copy_from_slice(&self.created.year.to_le_bytes());
        out[0x5a] = self.created.month;
        out[0x5b] = self.created.day;
        let n = self.name.len().min(NAME_CAP - 1);
        out[0x5c..0x5c + n].copy_from_slice(&self.name[..n]);
        out
    }
}

struct AmiiboStand {
    lib: i32,
    state: i32,
    mount: i32,
    open: Option<usize>,
    dirty: bool,
    search: u32,
    reads: u32,
    last_access: u32,
    search_at: u64,
    find_at: u64,
    lift_at: u64,
    on: Option<Box<Tag>>,
    ready: Option<Box<Tag>>,
    buf: [u8; PN_AMIIBO_AREA_SIZE],
    writes: VecDeque<WriteItem>,
}

impl AmiiboStand {
    fn new() -> Self {
        Self {
            lib: 0,
            state: PN_AMIIBO_STATE_INIT,
            mount: 0,
            open: None,
            dirty: false,
            search: 0,
            reads: 0,
            last_access: 0,
            search_at: 0,
            find_at: 0,
            lift_at: 0,
            on: None,
            ready: None,
            buf: [0; PN_AMIIBO_AREA_SIZE],
            writes: VecDeque::new(),
        }
    }

    fn init(&mut self) {
        self.lib = 1;
    }

    fn lib_state(&self) -> i32 {
        self.lib
    }

    fn device_state(&self) -> i32 {
        self.state
    }

    fn lift(&mut self) -> PnAmiiboLiftResult {
        if self.on.is_none() {
            return PnAmiiboLiftResult::default();
        }
        let dropped_dirty = self.state == PN_AMIIBO_STATE_MOUNTED && self.dirty;
        self.on = None;
        self.mount = 0;
        self.open = None;
        self.dirty = false;
        self.lift_at = 0;
        self.state = PN_AMIIBO_STATE_REMOVED;
        PnAmiiboLiftResult {
            deactivate: true,
            dropped_dirty,
        }
    }

    fn place(&mut self, desc: &[u8]) -> PnAmiiboPlaceResult {
        let Some(tag) = parse_desc(desc) else {
            return PnAmiiboPlaceResult::default();
        };
        let mut res = PnAmiiboPlaceResult::default();
        copy_cstr(&mut res.key, &tag.key);
        let note = tag.format_areas_note();
        copy_cstr(&mut res.areas_note, note.as_bytes());

        if self.on.is_some() {
            let lr = self.lift();
            res.deactivate = lr.deactivate;
            res.dropped_dirty = lr.dropped_dirty;
        }
        if self.state == PN_AMIIBO_STATE_SEARCH {
            self.on = Some(Box::new(tag));
            self.ready = None;
            self.state = PN_AMIIBO_STATE_FOUND;
            self.find_at = 0;
            res.activate = true;
            res.result = 1;
        } else {
            self.ready = Some(Box::new(tag));
            res.result = 2;
        }
        res
    }

    fn remove(&mut self) -> PnAmiiboLiftResult {
        self.ready = None;
        self.find_at = 0;
        self.lift()
    }

    fn start_detection(&mut self, now_ns: u64) -> bool {
        if self.state != PN_AMIIBO_STATE_FOUND && self.state != PN_AMIIBO_STATE_MOUNTED {
            self.state = PN_AMIIBO_STATE_SEARCH;
            self.search = self.search.wrapping_add(1);
            self.search_at = now_ns;
            if self.ready.is_some() {
                self.find_at = now_ns.saturating_add(PN_AMIIBO_FIND_NS);
                return true;
            }
        }
        false
    }

    fn stop_detection(&mut self) -> PnAmiiboLiftResult {
        let lr = self.lift();
        self.state = PN_AMIIBO_STATE_INIT;
        self.search_at = 0;
        self.find_at = 0;
        lr
    }

    fn finalize(&mut self) -> PnAmiiboLiftResult {
        let lr = self.lift();
        self.state = PN_AMIIBO_STATE_INIT;
        self.lib = 0;
        self.search_at = 0;
        self.find_at = 0;
        lr
    }

    fn mount(&mut self, target: i32) -> u32 {
        if self.on.is_none() {
            return PN_AMIIBO_RES_TAG_GONE;
        }
        if self.state != PN_AMIIBO_STATE_FOUND && self.state != PN_AMIIBO_STATE_MOUNTED {
            return PN_AMIIBO_RES_WRONG_STATE;
        }
        self.state = PN_AMIIBO_STATE_MOUNTED;
        self.mount = if target != 0 {
            target
        } else {
            PN_AMIIBO_MOUNT_ROM | PN_AMIIBO_MOUNT_RAM
        };
        self.open = None;
        self.dirty = false;
        self.lift_at = 0;
        self.reads = self.reads.wrapping_add(1);
        PN_AMIIBO_RES_OK
    }

    fn unmount(&mut self, now_ns: u64) -> (u32, bool) {
        if self.on.is_none() {
            return (PN_AMIIBO_RES_TAG_GONE, false);
        }
        if self.state != PN_AMIIBO_STATE_MOUNTED {
            return (PN_AMIIBO_RES_WRONG_STATE, false);
        }
        self.state = PN_AMIIBO_STATE_FOUND;
        self.mount = 0;
        self.open = None;
        self.dirty = false;
        self.lift_at = now_ns.saturating_add(PN_AMIIBO_LIFT_NS);
        (PN_AMIIBO_RES_OK, true)
    }

    fn mounted(&self, need: i32) -> u32 {
        if self.on.is_none() {
            return PN_AMIIBO_RES_TAG_GONE;
        }
        if self.state != PN_AMIIBO_STATE_MOUNTED || (self.mount & need) != need {
            return PN_AMIIBO_RES_WRONG_STATE;
        }
        PN_AMIIBO_RES_OK
    }

    fn tag_info(&self) -> Result<[u8; PN_AMIIBO_TAG_INFO_SIZE], u32> {
        let Some(tag) = self.on.as_deref() else {
            return Err(PN_AMIIBO_RES_TAG_GONE);
        };
        Ok(tag.pack_tag_info())
    }

    fn model_info(&self) -> Result<[u8; PN_AMIIBO_MODEL_INFO_SIZE], u32> {
        let r = self.mounted(0);
        if r != PN_AMIIBO_RES_OK {
            return Err(r);
        }
        Ok(self.on.as_deref().unwrap().pack_model_info())
    }

    fn common_info(&self) -> Result<[u8; PN_AMIIBO_COMMON_INFO_SIZE], u32> {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return Err(r);
        }
        Ok(self.on.as_deref().unwrap().pack_common_info())
    }

    fn register_info(&self) -> Result<[u8; PN_AMIIBO_REGISTER_INFO_SIZE], u32> {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return Err(r);
        }
        Ok(self.on.as_deref().unwrap().pack_register_info())
    }

    fn applet_register_info(&self) -> Result<[u8; PN_AMIIBO_REGISTER_INFO_SIZE], u32> {
        let Some(tag) = self.on.as_deref() else {
            return Err(PN_AMIIBO_RES_TAG_GONE);
        };
        Ok(tag.pack_register_info())
    }

    fn queue_write(&mut self, idx: usize) -> PnAmiiboWriteFlags {
        let mut dropped_oldest = false;
        if self.writes.len() == PN_AMIIBO_MAX_WRITES {
            self.writes.pop_front();
            dropped_oldest = true;
        }
        let tag = self
            .on
            .as_deref()
            .expect("queue_write requires tag on stand");
        let area = &tag.areas[idx];
        self.writes.push_back(WriteItem {
            dir: tag.dir.clone(),
            title: tag.title.clone(),
            access: area.access,
            data: area.data,
            writes: tag.writes,
            written: tag.written,
        });
        PnAmiiboWriteFlags {
            queued: true,
            dropped_oldest,
        }
    }

    fn open_area(&mut self, access: u32) -> u32 {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return r;
        }
        self.last_access = access;
        let tag = self.on.as_deref().unwrap();
        let Some(idx) = tag.area_of(access) else {
            return PN_AMIIBO_RES_AREA_NONE;
        };
        self.open = Some(idx);
        self.buf = tag.areas[idx].data;
        self.dirty = false;
        PN_AMIIBO_RES_OK
    }

    fn get_area(&self, sz: u64) -> Result<(&[u8], u64), u32> {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return Err(r);
        }
        if self.open.is_none() {
            return Err(PN_AMIIBO_RES_AREA_NONE);
        }
        let k = sz.min(PN_AMIIBO_AREA_SIZE as u64) as usize;
        Ok((&self.buf[..k], k as u64))
    }

    fn set_area(&mut self, data: &[u8]) -> u32 {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return r;
        }
        if self.open.is_none() {
            return PN_AMIIBO_RES_AREA_NONE;
        }
        if data.len() > PN_AMIIBO_AREA_SIZE {
            return PN_AMIIBO_RES_WRONG_SIZE;
        }
        self.buf.fill(0);
        self.buf[..data.len()].copy_from_slice(data);
        self.dirty = true;
        PN_AMIIBO_RES_OK
    }

    fn flush(&mut self) -> (u32, PnAmiiboWriteFlags) {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return (r, PnAmiiboWriteFlags::default());
        }
        if let Some(idx) = self.open
            && self.dirty
        {
            let tag = self.on.as_deref_mut().unwrap();
            tag.areas[idx].data = self.buf;
            tag.writes = tag.writes.wrapping_add(1);
            tag.written = tag.today;
            self.dirty = false;
            return (PN_AMIIBO_RES_OK, self.queue_write(idx));
        }
        (PN_AMIIBO_RES_OK, PnAmiiboWriteFlags::default())
    }

    fn create_area_from(
        &mut self,
        access: u32,
        size: u32,
        recreate: bool,
        fill: impl FnOnce(&mut [u8]),
    ) -> (u32, PnAmiiboWriteFlags) {
        let r = self.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return (r, PnAmiiboWriteFlags::default());
        }
        if (size as usize) > PN_AMIIBO_AREA_SIZE {
            return (PN_AMIIBO_RES_WRONG_SIZE, PnAmiiboWriteFlags::default());
        }
        let existing = self.on.as_deref().unwrap().area_of(access);
        if existing.is_some() && !recreate {
            return (PN_AMIIBO_RES_AREA_EXISTS, PnAmiiboWriteFlags::default());
        }
        let idx = match existing {
            Some(i) => i,
            None => {
                let tag = self.on.as_deref_mut().unwrap();
                if tag.areas.len() == PN_AMIIBO_MAX_AREAS {
                    tag.areas.remove(0);
                    self.open = match self.open {
                        Some(o) if o > 0 => Some(o - 1),
                        _ => None,
                    };
                }
                let i = tag.areas.len();
                tag.areas.push(Area {
                    access,
                    data: [0; PN_AMIIBO_AREA_SIZE],
                });
                i
            }
        };
        let tag = self.on.as_deref_mut().unwrap();
        tag.areas[idx].data.fill(0);
        fill(&mut tag.areas[idx].data[..size as usize]);
        tag.writes = tag.writes.wrapping_add(1);
        tag.written = tag.today;
        self.last_access = access;
        self.open = Some(idx);
        self.buf = tag.areas[idx].data;
        self.dirty = false;
        let flags = self.queue_write(idx);
        (PN_AMIIBO_RES_OK, flags)
    }

    #[cfg(test)]
    fn create_area(
        &mut self,
        access: u32,
        data: Option<&[u8]>,
        size: u32,
        recreate: bool,
    ) -> (u32, PnAmiiboWriteFlags) {
        self.create_area_from(access, size, recreate, |dst| {
            if let Some(src) = data {
                let n = src.len().min(dst.len());
                dst[..n].copy_from_slice(&src[..n]);
            }
        })
    }

    fn tick(
        &mut self,
        now_ns: u64,
        pop_write: bool,
    ) -> (PnAmiiboTickResult, Option<PnAmiiboWrite>) {
        let mut res = PnAmiiboTickResult::default();
        if self.find_at != 0 && now_ns >= self.find_at {
            self.find_at = 0;
            if self.state == PN_AMIIBO_STATE_SEARCH
                && let Some(ready) = self.ready.take()
            {
                self.on = Some(ready);
                self.state = PN_AMIIBO_STATE_FOUND;
                res.activate = true;
            }
        }
        if self.lift_at != 0 && now_ns >= self.lift_at {
            self.lift_at = 0;
            if self.state == PN_AMIIBO_STATE_FOUND {
                let lr = self.lift();
                res.deactivate = lr.deactivate;
                res.dropped_dirty = lr.dropped_dirty;
            }
        }
        let write = if pop_write {
            self.writes.pop_front().map(|w| w.to_c())
        } else {
            None
        };
        res.has_write = write.is_some();
        res.more_writes = !self.writes.is_empty();
        let mut next = 0u64;
        if self.find_at != 0 {
            next = self.find_at;
        }
        if self.lift_at != 0 && (next == 0 || self.lift_at < next) {
            next = self.lift_at;
        }
        res.next_deadline_ns = next;
        (res, write)
    }

    fn status(&self, enabled: i32, now_ns: u64) -> Vec<u8> {
        let ms = if self.state == PN_AMIIBO_STATE_SEARCH && self.search_at != 0 {
            now_ns.saturating_sub(self.search_at) / 1_000_000
        } else {
            0
        };
        let on_key = self.on.as_deref().map_or(&[][..], |t| t.key.as_slice());
        let ready_key = self.ready.as_deref().map_or(&[][..], |t| t.key.as_slice());
        let mut out = Vec::with_capacity(192);
        let head = format!(
            "enabled={enabled}\nlib={}\nstate={}\nsearch={}\nsearching_ms={ms}\non=",
            self.lib, self.state, self.search
        );
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(on_key);
        out.extend_from_slice(b"\nready=");
        out.extend_from_slice(ready_key);
        let tail = format!("\nreads={}\naccess={:08x}\n", self.reads, self.last_access);
        out.extend_from_slice(tail.as_bytes());
        out
    }
}

static STAND: LazyLock<Mutex<AmiiboStand>> = LazyLock::new(|| Mutex::new(AmiiboStand::new()));

fn lock_stand() -> MutexGuard<'static, AmiiboStand> {
    STAND.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ffi_guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

/// Marks the `nn::nfp` library initialized (`lib = 1`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_init() {
    ffi_guard((), || {
        lock_stand().init();
    });
}

/// Returns the `nn::nfp` library state (`0` uninitialized, `1` initialized).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_lib_state() -> i32 {
    ffi_guard(0, || lock_stand().lib_state())
}

/// Finalizes the `nn::nfp` library: lifts any tag on the stand, resets state to `INIT`, and sets `lib = 0`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_finalize() -> PnAmiiboLiftResult {
    ffi_guard(PnAmiiboLiftResult::default(), || lock_stand().finalize())
}

/// Returns the current `nn::nfp::DeviceState`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_device_state() -> i32 {
    ffi_guard(PN_AMIIBO_STATE_INIT, || lock_stand().device_state())
}

/// Parses an app amiibo description and places it on the stand (or queues it as ready).
///
/// # Safety
/// `desc` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_place(desc: *const c_char) -> PnAmiiboPlaceResult {
    ffi_guard(PnAmiiboPlaceResult::default(), || {
        if desc.is_null() {
            return PnAmiiboPlaceResult::default();
        }
        // SAFETY: `desc` is non-null and NUL-terminated per contract.
        let bytes = unsafe { CStr::from_ptr(desc) }.to_bytes();
        lock_stand().place(bytes)
    })
}

/// Removes both any tag on the stand and any tag placed in advance.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_remove() -> PnAmiiboLiftResult {
    ffi_guard(PnAmiiboLiftResult::default(), || lock_stand().remove())
}

/// Starts tag detection at `now_ns`; returns `true` when the helper thread should be woken for a pending find deadline.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_start_detection(now_ns: u64) -> bool {
    ffi_guard(false, || lock_stand().start_detection(now_ns))
}

/// Stops tag detection and lifts any tag currently on the stand.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_stop_detection() -> PnAmiiboLiftResult {
    ffi_guard(PnAmiiboLiftResult::default(), || {
        lock_stand().stop_detection()
    })
}

/// Mounts the tag on the stand with `target` (0 defaults to `ROM | RAM`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_mount(target: i32) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || lock_stand().mount(target))
}

/// Unmounts the tag on the stand and arms the 1 s lift timer from `now_ns`.
///
/// # Safety
/// `wake_ticker` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_unmount(now_ns: u64, wake_ticker: *mut bool) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        let (r, wake) = lock_stand().unmount(now_ns);
        if !wake_ticker.is_null() {
            // SAFETY: caller guarantees `wake_ticker` is writable when non-null.
            unsafe { wake_ticker.write(wake) };
        }
        r
    })
}

/// Packs `nn::nfp::TagInfo` (0x58 bytes) into `out`.
///
/// # Safety
/// `out` must be null or writable for `PN_AMIIBO_TAG_INFO_SIZE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_tag_info(out: *mut u8) -> u32 {
    ffi_guard(PN_AMIIBO_RES_TAG_GONE, || match lock_stand().tag_info() {
        Ok(bytes) => {
            if !out.is_null() {
                // SAFETY: `out` has `PN_AMIIBO_TAG_INFO_SIZE` writable bytes per contract.
                unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
            }
            PN_AMIIBO_RES_OK
        }
        Err(r) => r,
    })
}

/// Packs `nn::nfp::ModelInfo` (0x40 bytes) into `out`.
///
/// # Safety
/// `out` must be null or writable for `PN_AMIIBO_MODEL_INFO_SIZE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_model_info(out: *mut u8) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        match lock_stand().model_info() {
            Ok(bytes) => {
                if !out.is_null() {
                    // SAFETY: `out` has `PN_AMIIBO_MODEL_INFO_SIZE` writable bytes per contract.
                    unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
                }
                PN_AMIIBO_RES_OK
            }
            Err(r) => r,
        }
    })
}

/// Packs `nn::nfp::CommonInfo` (0x40 bytes) into `out`.
///
/// # Safety
/// `out` must be null or writable for `PN_AMIIBO_COMMON_INFO_SIZE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_common_info(out: *mut u8) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        match lock_stand().common_info() {
            Ok(bytes) => {
                if !out.is_null() {
                    // SAFETY: `out` has `PN_AMIIBO_COMMON_INFO_SIZE` writable bytes per contract.
                    unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
                }
                PN_AMIIBO_RES_OK
            }
            Err(r) => r,
        }
    })
}

/// Packs `nn::nfp::RegisterInfo` (0x100 bytes) into `out` when mounted with RAM.
///
/// # Safety
/// `out` must be null or writable for `PN_AMIIBO_REGISTER_INFO_SIZE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_register_info(out: *mut u8) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        match lock_stand().register_info() {
            Ok(bytes) => {
                if !out.is_null() {
                    // SAFETY: `out` has `PN_AMIIBO_REGISTER_INFO_SIZE` writable bytes per contract.
                    unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
                }
                PN_AMIIBO_RES_OK
            }
            Err(r) => r,
        }
    })
}

/// Checks whether a tag is on the stand for the settings applets, optionally packing
/// `nn::nfp::RegisterInfo` (0x100 bytes) into `reg_out`.
///
/// # Safety
/// `reg_out` must be null or writable for `PN_AMIIBO_REGISTER_INFO_SIZE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_applet_register_info(reg_out: *mut u8) -> u32 {
    ffi_guard(PN_AMIIBO_RES_TAG_GONE, || {
        match lock_stand().applet_register_info() {
            Ok(bytes) => {
                if !reg_out.is_null() {
                    // SAFETY: `reg_out` has `PN_AMIIBO_REGISTER_INFO_SIZE` writable bytes per contract.
                    unsafe { reg_out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
                }
                PN_AMIIBO_RES_OK
            }
            Err(r) => r,
        }
    })
}

/// Opens the application area for `access` on the mounted tag.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_amiibo_open_area(access: u32) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || lock_stand().open_area(access))
}

/// Reads up to `sz` bytes from the open application area into `buf`.
///
/// # Safety
/// `buf` must be writable for `min(sz, PN_AMIIBO_AREA_SIZE)` bytes when `sz > 0`, and
/// `out_written` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_get_area(
    buf: *mut u8,
    sz: u64,
    out_written: *mut u64,
) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        let stand = lock_stand();
        match stand.get_area(sz) {
            Ok((src, k)) => {
                if k > 0 && !buf.is_null() {
                    // SAFETY: `buf` is writable for `k` bytes per contract.
                    unsafe { buf.copy_from_nonoverlapping(src.as_ptr(), k as usize) };
                }
                if !out_written.is_null() {
                    // SAFETY: `out_written` is writable when non-null.
                    unsafe { out_written.write(k) };
                }
                PN_AMIIBO_RES_OK
            }
            Err(r) => {
                if !out_written.is_null() {
                    // SAFETY: `out_written` is writable when non-null.
                    unsafe { out_written.write(0) };
                }
                r
            }
        }
    })
}

/// Stages `sz` bytes into the open application area buffer until `Flush`.
///
/// # Safety
/// `buf` must be readable for `sz` bytes when `sz > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_set_area(buf: *const u8, sz: u64) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        let mut stand = lock_stand();
        let r = stand.mounted(PN_AMIIBO_MOUNT_RAM);
        if r != PN_AMIIBO_RES_OK {
            return r;
        }
        if stand.open.is_none() {
            return PN_AMIIBO_RES_AREA_NONE;
        }
        if sz > PN_AMIIBO_AREA_SIZE as u64 {
            return PN_AMIIBO_RES_WRONG_SIZE;
        }
        let data = if sz == 0 {
            &[]
        } else if buf.is_null() {
            return PN_AMIIBO_RES_WRONG_SIZE;
        } else {
            // SAFETY: all preconditions passed; `buf` is non-null and readable for `sz` bytes per contract.
            unsafe { slice::from_raw_parts(buf, sz as usize) }
        };
        stand.set_area(data)
    })
}

/// Flushes dirty changes in the open area back to the tag and queues a helper-thread write.
///
/// # Safety
/// `out_flags` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_flush(out_flags: *mut PnAmiiboWriteFlags) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        let (r, flags) = lock_stand().flush();
        if !out_flags.is_null() {
            // SAFETY: `out_flags` is writable when non-null.
            unsafe { out_flags.write(flags) };
        }
        r
    })
}

/// Creates (or recreates when `recreate` is true) the application area for `access` and queues a write.
///
/// # Safety
/// `data` must be null or readable for `size` bytes (when `size <= PN_AMIIBO_AREA_SIZE`), and
/// `out_flags` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_create_area(
    access: u32,
    data: *const u8,
    size: u32,
    recreate: bool,
    out_flags: *mut PnAmiiboWriteFlags,
) -> u32 {
    ffi_guard(PN_AMIIBO_RES_WRONG_STATE, || {
        let (r, flags) = lock_stand().create_area_from(access, size, recreate, |dst| {
            if !data.is_null() && !dst.is_empty() {
                // SAFETY: all preconditions (`mounted`, `size <= PN_AMIIBO_AREA_SIZE`,
                // not `AREA_EXISTS`) passed; `data` is non-null and readable for `dst.len()` bytes.
                let src = unsafe { slice::from_raw_parts(data, dst.len()) };
                dst.copy_from_slice(src);
            }
        });
        if !out_flags.is_null() {
            // SAFETY: `out_flags` is writable when non-null.
            unsafe { out_flags.write(flags) };
        }
        r
    })
}

/// Advances find/lift timers at `now_ns` and pops one queued write into `write_out` if present.
///
/// # Safety
/// `write_out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_tick(
    now_ns: u64,
    write_out: *mut PnAmiiboWrite,
) -> PnAmiiboTickResult {
    ffi_guard(PnAmiiboTickResult::default(), || {
        let (res, write) = lock_stand().tick(now_ns, !write_out.is_null());
        if let Some(w) = write {
            // SAFETY: `write_out` is non-null (checked above) and writable per contract.
            unsafe { write_out.write(w) };
        }
        res
    })
}

/// Formats the app status `key=value` lines into `out` (up to `cap` bytes including NUL),
/// returning the full formatted byte length (matching `snprintf`).
///
/// # Safety
/// `out` must be null or writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_amiibo_status(
    enabled: i32,
    now_ns: u64,
    out: *mut c_char,
    cap: usize,
) -> usize {
    if !out.is_null() && cap > 0 {
        // SAFETY: `cap > 0` and `out` is writable for `cap` bytes per contract.
        unsafe { out.write(0) };
    }
    ffi_guard(0, || {
        let bytes = lock_stand().status(enabled, now_ns);
        if !out.is_null() && cap > 0 {
            let n = bytes.len().min(cap - 1);
            for (i, &b) in bytes[..n].iter().enumerate() {
                // SAFETY: `i < cap - 1 < cap` and `out` is writable for `cap` bytes.
                unsafe { out.add(i).write(b as c_char) };
            }
            // SAFETY: `n < cap` and `out` is writable for `cap` bytes.
            unsafe { out.add(n).write(0) };
        }
        bytes.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn sample_mii_hex() -> String {
        let mut s = String::with_capacity(MII_SIZE * 2);
        for i in 0..MII_SIZE {
            let _ = write!(s, "{:02x}", (i * 7 + 3) & 0xff);
        }
        s
    }

    fn sample_desc(extra: &str) -> String {
        format!(
            "key=test-one\nid=0102030405060702\nuid=04a1b2c3d4e5f6\nname=Testfigure\nmii={}\ncreated=2026-01-02\nwritten=2026-03-04\ntoday=2026-11-24\nwrites=5\ndir=/data/amiibo/1\ntitle=deadbeefcafebabe\n{extra}",
            sample_mii_hex()
        )
    }

    fn cstr_to_string(buf: &[c_char]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let bytes: Vec<u8> = buf[..len].iter().map(|&c| c as u8).collect();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn parse_valid_and_required_fields() {
        let tag = parse_desc(sample_desc("area=00000001:a1a2a3\n").as_bytes()).unwrap();
        assert_eq!(tag.key, b"test-one");
        assert_eq!(tag.id, [1, 2, 3, 4, 5, 6, 7, 2]);
        assert_eq!(tag.uid, [0x04, 0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6]);
        assert_eq!(tag.mii[0], 3);
        assert_eq!(tag.mii[1], 10);
        assert_eq!(tag.name, b"Testfigure");
        assert_eq!(tag.dir, b"/data/amiibo/1");
        assert_eq!(tag.title, b"deadbeefcafebabe");
        assert_eq!(
            tag.created,
            PnAmiiboDate {
                year: 2026,
                month: 1,
                day: 2
            }
        );
        assert_eq!(
            tag.written,
            PnAmiiboDate {
                year: 2026,
                month: 3,
                day: 4
            }
        );
        assert_eq!(
            tag.today,
            PnAmiiboDate {
                year: 2026,
                month: 11,
                day: 24
            }
        );
        assert_eq!(tag.writes, 5);
        assert_eq!(tag.areas.len(), 1);
        assert_eq!(tag.areas[0].access, 1);
        assert_eq!(&tag.areas[0].data[..4], &[0xa1, 0xa2, 0xa3, 0x00]);
    }

    #[test]
    fn parse_rejects_missing_or_malformed_required_fields() {
        let mii = sample_mii_hex();
        // Missing each required field in turn
        assert!(parse_desc(b"").is_none());
        assert!(
            parse_desc(format!("uid=04a1b2c3d4e5f6\nmii={mii}\ndir=/a\n").as_bytes()).is_none()
        );
        assert!(
            parse_desc(format!("id=0102030405060702\nmii={mii}\ndir=/a\n").as_bytes()).is_none()
        );
        assert!(parse_desc(b"id=0102030405060702\nuid=04a1b2c3d4e5f6\ndir=/a\n").is_none());
        assert!(
            parse_desc(format!("id=0102030405060702\nuid=04a1b2c3d4e5f6\nmii={mii}\n").as_bytes())
                .is_none()
        );
        // Empty dir or dir >= 512 bytes fails need |= 8
        assert!(
            parse_desc(
                format!("id=0102030405060702\nuid=04a1b2c3d4e5f6\nmii={mii}\ndir=\n").as_bytes()
            )
            .is_none()
        );
        let long_dir = "a".repeat(512);
        assert!(
            parse_desc(
                format!("id=0102030405060702\nuid=04a1b2c3d4e5f6\nmii={mii}\ndir={long_dir}\n")
                    .as_bytes()
            )
            .is_none()
        );
        // Dir of 511 bytes succeeds
        let ok_dir = "a".repeat(511);
        assert!(
            parse_desc(
                format!("id=0102030405060702\nuid=04a1b2c3d4e5f6\nmii={mii}\ndir={ok_dir}\n")
                    .as_bytes()
            )
            .is_some()
        );
        // Non-hex or wrong length
        assert!(
            parse_desc(
                format!("id=01020304050607zz\nuid=04a1b2c3d4e5f6\nmii={mii}\ndir=/a\n").as_bytes()
            )
            .is_none()
        );
        assert!(
            parse_desc(
                format!("id=0102030405060702\nuid=04a1b2c3d4e5\nmii={mii}\ndir=/a\n").as_bytes()
            )
            .is_none()
        );
    }

    #[test]
    fn parse_date_validation_and_defaults() {
        let mii = sample_mii_hex();
        let base = format!("id=0102030405060702\nuid=04a1b2c3d4e5f6\nmii={mii}\ndir=/a\n");

        // All dates absent -> default 2026-01-01
        let t = parse_desc(base.as_bytes()).unwrap();
        let def = PnAmiiboDate {
            year: 2026,
            month: 1,
            day: 1,
        };
        assert_eq!(t.today, def);
        assert_eq!(t.created, def);
        assert_eq!(t.written, def);

        // Only written present -> today = written, created = today
        let t = parse_desc(format!("{base}written=2025-07-19\n").as_bytes()).unwrap();
        let d = PnAmiiboDate {
            year: 2025,
            month: 7,
            day: 19,
        };
        assert_eq!(t.written, d);
        assert_eq!(t.today, d);
        assert_eq!(t.created, d);

        // Only created present -> today = 2026-01-01, written = created
        let t = parse_desc(format!("{base}created=2024-02-29\n").as_bytes()).unwrap();
        assert_eq!(t.today, def);
        assert_eq!(
            t.created,
            PnAmiiboDate {
                year: 2024,
                month: 2,
                day: 29
            }
        );
        assert_eq!(t.written, t.created);

        // Invalid date bounds are ignored
        assert!(parse_date(b"1999-12-31").is_none());
        assert!(parse_date(b"2100-01-01").is_none());
        assert!(parse_date(b"2026-00-10").is_none());
        assert!(parse_date(b"2026-13-10").is_none());
        assert!(parse_date(b"2026-01-00").is_none());
        assert!(parse_date(b"2026-01-32").is_none());
        assert!(parse_date(b"2026-01-02      ").is_none()); // len == 16
        assert_eq!(
            parse_date(b"2000-1-1"),
            Some(PnAmiiboDate {
                year: 2000,
                month: 1,
                day: 1
            })
        );
        assert_eq!(
            parse_date(b"2099-12-31"),
            Some(PnAmiiboDate {
                year: 2099,
                month: 12,
                day: 31
            })
        );
    }

    #[test]
    fn parse_areas_edge_cases_and_max_limit() {
        let mut extra = String::new();
        // Skipped: empty data (vl == 9), odd hex length, too large (0xd9 bytes), bad separator, bad hex
        extra.push_str("area=00000001:\n");
        extra.push_str("area=00000002:abc\n");
        let too_big = "aa".repeat(PN_AMIIBO_AREA_SIZE + 1);
        let _ = writeln!(extra, "area=00000003:{too_big}");
        extra.push_str("area=00000004-aabb\n");
        extra.push_str("area=0000000g:aabb\n");
        // 18 valid areas -> capped at PN_AMIIBO_MAX_AREAS (16)
        for i in 0..18u32 {
            let _ = writeln!(extra, "area={:08x}:{:02x}ff", 0x100 + i, i as u8);
        }
        let tag = parse_desc(sample_desc(&extra).as_bytes()).unwrap();
        assert_eq!(tag.areas.len(), PN_AMIIBO_MAX_AREAS);
        assert_eq!(tag.areas[0].access, 0x100);
        assert_eq!(tag.areas[0].data[0], 0);
        assert_eq!(tag.areas[0].data[1], 0xff);
        assert_eq!(tag.areas[15].access, 0x10f);
        // Also test truncation of key/name/title and writes parsing
        let long_name = "N".repeat(60);
        let t2 = parse_desc(sample_desc(&format!("name={long_name}\nwrites=65540\n")).as_bytes())
            .unwrap();
        assert_eq!(t2.name.len(), 40);
        assert_eq!(t2.writes, 4); // 65540 as u16
    }

    #[test]
    fn state_machine_search_place_mount_unmount_and_lift() {
        let mut stand = AmiiboStand::new();
        assert_eq!(stand.lib_state(), 0);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_INIT);

        stand.init();
        assert_eq!(stand.lib_state(), 1);

        // StartDetection transitions INIT -> SEARCH
        assert!(!stand.start_detection(1_000_000));
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_SEARCH);

        // Bad description leaves SEARCH intact
        let bad = stand.place(b"key=x\nid=12\n");
        assert_eq!(bad.result, 0);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_SEARCH);

        // Placed while searching -> FOUND immediately, activate=true
        let p = stand.place(sample_desc("area=00000001:a1a2a3\n").as_bytes());
        assert_eq!(p.result, 1);
        assert!(p.activate);
        assert!(!p.deactivate);
        assert!(!p.dropped_dirty);
        assert_eq!(cstr_to_string(&p.key), "test-one");
        assert_eq!(cstr_to_string(&p.areas_note), "game data on it: 00000001");
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_FOUND);

        // StartDetection while FOUND is a no-op
        assert!(!stand.start_detection(2_000_000));
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_FOUND);

        // Mount ROM only -> ModelInfo works, CommonInfo fails with WRONG_STATE
        assert_eq!(stand.model_info().unwrap_err(), PN_AMIIBO_RES_WRONG_STATE);
        assert_eq!(stand.mount(PN_AMIIBO_MOUNT_ROM), PN_AMIIBO_RES_OK);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_MOUNTED);
        assert!(stand.model_info().is_ok());
        assert_eq!(stand.common_info().unwrap_err(), PN_AMIIBO_RES_WRONG_STATE);

        // Unmount schedules 1s lift timer
        let (r, wake) = stand.unmount(10_000_000_000);
        assert_eq!(r, PN_AMIIBO_RES_OK);
        assert!(wake);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_FOUND);

        // Mount within 1s cancels lift timer (target 0 defaults to ROM | RAM)
        assert_eq!(stand.mount(0), PN_AMIIBO_RES_OK);
        assert_eq!(stand.lift_at, 0);
        assert!(stand.common_info().is_ok());
        assert!(stand.register_info().is_ok());

        // Unmount again, tick before deadline does not lift, tick at deadline lifts to REMOVED
        let (r, wake) = stand.unmount(20_000_000_000);
        assert_eq!(r, PN_AMIIBO_RES_OK);
        assert!(wake);
        let (t1, _) = stand.tick(20_500_000_000, true);
        assert!(!t1.deactivate);
        assert_eq!(t1.next_deadline_ns, 20_000_000_000 + PN_AMIIBO_LIFT_NS);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_FOUND);

        let (t2, _) = stand.tick(20_000_000_000 + PN_AMIIBO_LIFT_NS, true);
        assert!(t2.deactivate);
        assert!(!t2.dropped_dirty);
        assert_eq!(t2.next_deadline_ns, 0);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_REMOVED);
        assert_eq!(stand.tag_info().unwrap_err(), PN_AMIIBO_RES_TAG_GONE);
    }

    #[test]
    fn placed_in_advance_and_find_timer() {
        let mut stand = AmiiboStand::new();
        stand.init();

        // Placed while INIT -> ready (2)
        let p = stand.place(sample_desc("").as_bytes());
        assert_eq!(p.result, 2);
        assert!(!p.activate);
        assert!(!p.deactivate);
        assert_eq!(cstr_to_string(&p.areas_note), "no game data on it");

        // StartDetection arms 300ms find timer and returns wake=true
        assert!(stand.start_detection(5_000_000_000));
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_SEARCH);

        // Before 300ms: still searching
        let (t1, _) = stand.tick(5_200_000_000, true);
        assert!(!t1.activate);
        assert_eq!(t1.next_deadline_ns, 5_000_000_000 + PN_AMIIBO_FIND_NS);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_SEARCH);

        // At 300ms: promoted from ready to on, activate=true
        let (t2, _) = stand.tick(5_000_000_000 + PN_AMIIBO_FIND_NS, true);
        assert!(t2.activate);
        assert_eq!(t2.next_deadline_ns, 0);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_FOUND);
        assert!(stand.ready.is_none());
        assert!(stand.on.is_some());

        // Replacing a tag already on the stand lifts it first (deactivate=true) and queues new tag as ready (2)
        let p2 = stand.place(sample_desc("").as_bytes());
        assert_eq!(p2.result, 2);
        assert!(p2.deactivate);
        assert!(!p2.activate);
        assert_eq!(stand.device_state(), PN_AMIIBO_STATE_REMOVED);
    }

    #[test]
    fn unflushed_dirty_drop_on_lift_stop_remove_finalize() {
        let desc = sample_desc("area=00000001:112233\n");
        for mode in 0..4 {
            let mut stand = AmiiboStand::new();
            stand.init();
            stand.start_detection(100);
            stand.place(desc.as_bytes());
            assert_eq!(stand.mount(0), PN_AMIIBO_RES_OK);
            assert_eq!(stand.open_area(1), PN_AMIIBO_RES_OK);
            assert_eq!(stand.set_area(&[9, 8, 7]), PN_AMIIBO_RES_OK);

            let (deact, dirty) = match mode {
                0 => {
                    let lr = stand.remove();
                    (lr.deactivate, lr.dropped_dirty)
                }
                1 => {
                    let lr = stand.stop_detection();
                    assert_eq!(stand.device_state(), PN_AMIIBO_STATE_INIT);
                    (lr.deactivate, lr.dropped_dirty)
                }
                2 => {
                    let lr = stand.finalize();
                    assert_eq!(stand.device_state(), PN_AMIIBO_STATE_INIT);
                    assert_eq!(stand.lib_state(), 0);
                    (lr.deactivate, lr.dropped_dirty)
                }
                _ => {
                    let pr = stand.place(desc.as_bytes());
                    (pr.deactivate, pr.dropped_dirty)
                }
            };
            assert!(deact, "mode {mode}");
            assert!(dirty, "mode {mode}");
        }
    }

    #[test]
    fn info_struct_packing_exact_bytes() {
        let mut stand = AmiiboStand::new();
        stand.start_detection(100);
        stand.place(sample_desc("").as_bytes());

        // TagInfo (0x58)
        let ti = stand.tag_info().unwrap();
        assert_eq!(ti.len(), 0x58);
        assert_eq!(&ti[0..7], &[0x04, 0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6]);
        assert_eq!(&ti[7..10], &[0, 0, 0]);
        assert_eq!(ti[10], 7);
        assert_eq!(u32::from_le_bytes(ti[0x20..0x24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(ti[0x24..0x28].try_into().unwrap()), 2);
        assert!(ti[0x28..0x58].iter().all(|&b| b == 0));

        // Applet RegisterInfo works even before mount
        let applet_ri = stand.applet_register_info().unwrap();
        assert_eq!(&applet_ri[0x5c..0x5c + 11], b"Testfigure\0");

        assert_eq!(stand.mount(0), PN_AMIIBO_RES_OK);

        // ModelInfo (0x40)
        let mi = stand.model_info().unwrap();
        assert_eq!(mi.len(), 0x40);
        assert_eq!(mi[0], 0x01);
        assert_eq!(mi[1], 0x02);
        assert_eq!(mi[2], 0x03);
        assert_eq!(mi[3], 0x04);
        assert_eq!(u16::from_le_bytes(mi[4..6].try_into().unwrap()), 0x0506);
        assert_eq!(mi[6], 0x07);
        assert!(mi[7..0x40].iter().all(|&b| b == 0));

        // CommonInfo (0x40)
        let ci = stand.common_info().unwrap();
        assert_eq!(ci.len(), 0x40);
        assert_eq!(u16::from_le_bytes(ci[0..2].try_into().unwrap()), 2026);
        assert_eq!(ci[2], 3);
        assert_eq!(ci[3], 4);
        assert_eq!(u16::from_le_bytes(ci[4..6].try_into().unwrap()), 5);
        assert_eq!(ci[6], 0);
        assert_eq!(ci[7], 0);
        assert_eq!(u32::from_le_bytes(ci[8..12].try_into().unwrap()), 0xd8);
        assert!(ci[12..0x40].iter().all(|&b| b == 0));

        // RegisterInfo (0x100)
        let ri = stand.register_info().unwrap();
        assert_eq!(ri.len(), 0x100);
        assert_eq!(ri[0], 3);
        assert_eq!(ri[1], 10);
        assert_eq!(u16::from_le_bytes(ri[0x58..0x5a].try_into().unwrap()), 2026);
        assert_eq!(ri[0x5a], 1);
        assert_eq!(ri[0x5b], 2);
        assert_eq!(&ri[0x5c..0x5c + 11], b"Testfigure\0");
        assert!(ri[0x5c + 11..0x100].iter().all(|&b| b == 0));
    }

    #[test]
    fn area_crud_eviction_and_write_queue_overflow() {
        let mut stand = AmiiboStand::new();
        stand.start_detection(100);
        stand.place(sample_desc("area=00000001:a1a2a3\n").as_bytes());
        assert_eq!(stand.mount(0), PN_AMIIBO_RES_OK);

        // Get/Set before Open -> AREA_NONE
        assert_eq!(stand.get_area(16).unwrap_err(), PN_AMIIBO_RES_AREA_NONE);
        assert_eq!(stand.set_area(&[1, 2]), PN_AMIIBO_RES_AREA_NONE);

        // Open existing area and read back
        assert_eq!(stand.open_area(1), PN_AMIIBO_RES_OK);
        let (data, got) = stand.get_area(0x100).unwrap();
        assert_eq!(got, PN_AMIIBO_AREA_SIZE as u64);
        assert_eq!(&data[..4], &[0xa1, 0xa2, 0xa3, 0]);
        // Partial read
        let (part, pgot) = stand.get_area(2).unwrap();
        assert_eq!(pgot, 2);
        assert_eq!(part, &[0xa1, 0xa2]);

        // Set too large -> WRONG_SIZE
        assert_eq!(
            stand.set_area(&[0u8; PN_AMIIBO_AREA_SIZE + 1]),
            PN_AMIIBO_RES_WRONG_SIZE
        );

        // Flush when clean does not increment writes or queue a write
        let (r, wf) = stand.flush();
        assert_eq!(r, PN_AMIIBO_RES_OK);
        assert!(!wf.queued);

        // Set + Flush queues write, bumps writes and updates written date to today
        assert_eq!(stand.set_area(&[9, 8, 7, 6]), PN_AMIIBO_RES_OK);
        let (r, wf) = stand.flush();
        assert_eq!(r, PN_AMIIBO_RES_OK);
        assert!(wf.queued);
        assert!(!wf.dropped_oldest);
        let ci = stand.common_info().unwrap();
        assert_eq!(u16::from_le_bytes(ci[4..6].try_into().unwrap()), 6);
        assert_eq!(ci[2], 11);
        assert_eq!(ci[3], 24);

        // Create already existing without recreate -> AREA_EXISTS
        let (r, _) = stand.create_area(1, Some(&[1, 2]), 2, false);
        assert_eq!(r, PN_AMIIBO_RES_AREA_EXISTS);
        // Create oversized -> WRONG_SIZE (even if access exists)
        let (r, _) = stand.create_area(1, None, (PN_AMIIBO_AREA_SIZE + 1) as u32, false);
        assert_eq!(r, PN_AMIIBO_RES_WRONG_SIZE);
        // Recreate existing succeeds and updates data
        let (r, wf) = stand.create_area(1, Some(&[4, 5]), 2, true);
        assert_eq!(r, PN_AMIIBO_RES_OK);
        assert!(wf.queued);
        let (data, _) = stand.get_area(4).unwrap();
        assert_eq!(data, &[4, 5, 0, 0]);

        // Fill up to 16 areas and then create a 17th -> evicts index 0 (access 1)
        // Also overflows the 8-entry write queue!
        let mut saw_drop = false;
        for id in 2u32..=17 {
            let payload = [id as u8; 4];
            let (r, wf) = stand.create_area(id, Some(&payload), 4, false);
            assert_eq!(r, PN_AMIIBO_RES_OK);
            assert!(wf.queued);
            if wf.dropped_oldest {
                saw_drop = true;
            }
        }
        assert!(saw_drop, "write queue overflow must flag dropped_oldest");
        assert_eq!(
            stand.on.as_deref().unwrap().areas.len(),
            PN_AMIIBO_MAX_AREAS
        );
        // Access 1 was evicted, access 2..=17 remain
        assert_eq!(stand.open_area(1), PN_AMIIBO_RES_AREA_NONE);
        assert_eq!(stand.open_area(2), PN_AMIIBO_RES_OK);
        assert_eq!(stand.open_area(17), PN_AMIIBO_RES_OK);

        // Write queue kept the 8 newest writes (access 10..=17)
        assert_eq!(stand.writes.len(), PN_AMIIBO_MAX_WRITES);
        for expected_access in 10u32..=17 {
            let (tr, w) = stand.tick(200, true);
            assert!(tr.has_write);
            let w = w.unwrap();
            assert_eq!(w.access, expected_access);
            assert_eq!(cstr_to_string(&w.dir), "/data/amiibo/1");
            assert_eq!(cstr_to_string(&w.title), "deadbeefcafebabe");
            assert_eq!(tr.more_writes, expected_access < 17);
        }
        let (tr, w) = stand.tick(300, true);
        assert!(!tr.has_write);
        assert!(w.is_none());
    }

    #[test]
    fn status_formatting_matches_exact_layout() {
        let mut stand = AmiiboStand::new();
        let s0 = String::from_utf8(stand.status(0, 10_000_000)).unwrap();
        assert_eq!(
            s0,
            "enabled=0\nlib=0\nstate=0\nsearch=0\nsearching_ms=0\non=\nready=\nreads=0\naccess=00000000\n"
        );

        stand.init();
        stand.start_detection(1_000_000_000);
        let s1 = String::from_utf8(stand.status(1, 1_045_500_000)).unwrap();
        assert_eq!(
            s1,
            "enabled=1\nlib=1\nstate=1\nsearch=1\nsearching_ms=45\non=\nready=\nreads=0\naccess=00000000\n"
        );

        stand.place(sample_desc("").as_bytes());
        stand.mount(0);
        let _ = stand.open_area(0x0a0b_0c0d);
        let s2 = String::from_utf8(stand.status(1, 2_000_000_000)).unwrap();
        assert_eq!(
            s2,
            "enabled=1\nlib=1\nstate=4\nsearch=1\nsearching_ms=0\non=test-one\nready=\nreads=1\naccess=0a0b0c0d\n"
        );
    }

    static FFI_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn ffi_smoke_and_status_truncation() {
        let _guard = FFI_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // Test the C FFI entry points end-to-end against the global stand and clean up after.
        pn_hz_amiibo_finalize();
        pn_hz_amiibo_remove();

        pn_hz_amiibo_init();
        assert_eq!(pn_hz_amiibo_lib_state(), 1);
        assert!(!pn_hz_amiibo_start_detection(1_000_000));
        assert_eq!(pn_hz_amiibo_device_state(), PN_AMIIBO_STATE_SEARCH);

        let cdesc = CString::new(sample_desc("area=00000001:deadbeef\n")).unwrap();
        // SAFETY: valid C string.
        let pr = unsafe { pn_hz_amiibo_place(cdesc.as_ptr()) };
        assert_eq!(pr.result, 1);
        assert!(pr.activate);

        let mut ti = [0u8; PN_AMIIBO_TAG_INFO_SIZE];
        // SAFETY: `ti` has `PN_AMIIBO_TAG_INFO_SIZE` bytes.
        assert_eq!(
            unsafe { pn_hz_amiibo_tag_info(ti.as_mut_ptr()) },
            PN_AMIIBO_RES_OK
        );
        assert_eq!(ti[10], 7);

        assert_eq!(pn_hz_amiibo_mount(0), PN_AMIIBO_RES_OK);
        assert_eq!(pn_hz_amiibo_open_area(1), PN_AMIIBO_RES_OK);

        let mut buf = [0u8; 4];
        let mut written = 0u64;
        // SAFETY: valid pointers.
        assert_eq!(
            unsafe { pn_hz_amiibo_get_area(buf.as_mut_ptr(), 4, &mut written) },
            PN_AMIIBO_RES_OK
        );
        assert_eq!(written, 4);
        assert_eq!(buf, [0xde, 0xad, 0xbe, 0xef]);

        // Status truncation returns full length and NUL-terminates within cap
        let mut small = [0 as c_char; 16];
        // SAFETY: `small` is 16 bytes.
        let full_len =
            unsafe { pn_hz_amiibo_status(1, 2_000_000, small.as_mut_ptr(), small.len()) };
        assert!(full_len > small.len());
        assert_eq!(small[15], 0);
        assert_eq!(cstr_to_string(&small), "enabled=1\nlib=1");

        pn_hz_amiibo_remove();
        pn_hz_amiibo_finalize();
        assert_eq!(pn_hz_amiibo_lib_state(), 0);
    }

    #[test]
    fn ffi_set_area_error_precedence_with_null_buf() {
        let _guard = FFI_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        pn_hz_amiibo_finalize();
        pn_hz_amiibo_remove();

        // Unplaced -> TAG_GONE (even with null buf)
        // SAFETY: error path returns before reading `buf`.
        assert_eq!(
            unsafe { pn_hz_amiibo_set_area(std::ptr::null(), 4) },
            PN_AMIIBO_RES_TAG_GONE
        );

        pn_hz_amiibo_init();
        pn_hz_amiibo_start_detection(1_000_000);
        let cdesc = CString::new(sample_desc("area=00000001:deadbeef\n")).unwrap();
        // SAFETY: valid C string.
        let pr = unsafe { pn_hz_amiibo_place(cdesc.as_ptr()) };
        assert_eq!(pr.result, 1);

        // Placed but unmounted -> WRONG_STATE
        // SAFETY: error path returns before reading `buf`.
        assert_eq!(
            unsafe { pn_hz_amiibo_set_area(std::ptr::null(), 4) },
            PN_AMIIBO_RES_WRONG_STATE
        );

        // Mounted with RAM but no area opened -> AREA_NONE
        assert_eq!(pn_hz_amiibo_mount(0), PN_AMIIBO_RES_OK);
        // SAFETY: error path returns before reading `buf`.
        assert_eq!(
            unsafe { pn_hz_amiibo_set_area(std::ptr::null(), 4) },
            PN_AMIIBO_RES_AREA_NONE
        );

        // Area opened -> null buf with sz > 0 returns WRONG_SIZE without dereferencing
        assert_eq!(pn_hz_amiibo_open_area(1), PN_AMIIBO_RES_OK);
        // SAFETY: null pointer checked before reading.
        assert_eq!(
            unsafe { pn_hz_amiibo_set_area(std::ptr::null(), 4) },
            PN_AMIIBO_RES_WRONG_SIZE
        );

        pn_hz_amiibo_remove();
        pn_hz_amiibo_finalize();
    }

    #[test]
    fn ffi_create_area_does_not_deref_on_error() {
        let _guard = FFI_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        pn_hz_amiibo_finalize();
        pn_hz_amiibo_remove();

        let bogus: *const u8 = std::ptr::without_provenance(0x1000);
        let mut wf = PnAmiiboWriteFlags::default();

        // Unplaced -> TAG_GONE without dereferencing `bogus`
        // SAFETY: preconditions fail before `bogus` is touched.
        assert_eq!(
            unsafe { pn_hz_amiibo_create_area(1, bogus, 4, false, &mut wf) },
            PN_AMIIBO_RES_TAG_GONE
        );
        assert!(!wf.queued);

        pn_hz_amiibo_init();
        pn_hz_amiibo_start_detection(1_000_000);
        let cdesc = CString::new(sample_desc("area=00000001:deadbeef\n")).unwrap();
        // SAFETY: valid C string.
        let pr = unsafe { pn_hz_amiibo_place(cdesc.as_ptr()) };
        assert_eq!(pr.result, 1);

        // Placed but unmounted -> WRONG_STATE without dereferencing `bogus`
        // SAFETY: preconditions fail before `bogus` is touched.
        assert_eq!(
            unsafe { pn_hz_amiibo_create_area(1, bogus, 4, false, &mut wf) },
            PN_AMIIBO_RES_WRONG_STATE
        );

        // Mounted, existing area with recreate=false -> AREA_EXISTS without dereferencing `bogus`
        assert_eq!(pn_hz_amiibo_mount(0), PN_AMIIBO_RES_OK);
        // SAFETY: preconditions fail before `bogus` is touched.
        assert_eq!(
            unsafe { pn_hz_amiibo_create_area(1, bogus, 4, false, &mut wf) },
            PN_AMIIBO_RES_AREA_EXISTS
        );
        assert!(!wf.queued);

        // Oversized -> WRONG_SIZE without dereferencing `bogus`
        // SAFETY: preconditions fail before `bogus` is touched.
        assert_eq!(
            unsafe {
                pn_hz_amiibo_create_area(2, bogus, (PN_AMIIBO_AREA_SIZE + 1) as u32, false, &mut wf)
            },
            PN_AMIIBO_RES_WRONG_SIZE
        );

        pn_hz_amiibo_remove();
        pn_hz_amiibo_finalize();
    }
}
