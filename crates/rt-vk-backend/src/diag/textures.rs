// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_TEX_PEEK=<hex key>[,…]` or `all`: each texture and image binding of those shaders' draws and dispatches
//! (texture ID, what it stands for, its storage and its image, the view made or none), and the render targets of every
//! pass that opens, to follow which textures share an image (a cube probe's faces and the lighting that samples it). The
//! first `DM_VK_LOG_LINES` (default 400) lines from frame `DM_VK_LOG_FROM` (default 0).
//!
//! `DM_VK_TEX_STATS_TABLE` (`vka_nanscan.c` has the format): the bindless textures a draw reads through a record table of
//! handles in a storage buffer, added to the textures the scan already has.

use super::cfmt::{Hex, Ptr, cut, strtol, words};
use super::{
    Binding, HOST, PN_VKB_RES_BUF, PN_VKB_RES_DRV, PnVkbDiagHost, PnVkbRes, listed, take_line, with,
};
use rt_config::{PnConfigStrId, pn_rt_config_live_str};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};

const LINES: i32 = 400;
const SEEN: usize = 8192;

/// The lines logged once a run, by a hash of what they say. Full = nothing more is new.
#[derive(Default)]
pub(super) struct Seen(Vec<u64>);

impl Seen {
    pub fn first(&mut self, h: u64) -> bool {
        let h = h | 1; // 0 marks a free slot
        self.0.resize(SEEN, 0);
        let start = (h ^ h >> 29) as u32 as usize;
        for n in 0..SEEN {
            let slot = &mut self.0[(start + n) % SEEN];
            if *slot == 0 {
                *slot = h;
                return true;
            }
            if *slot == h {
                return false;
            }
        }
        false
    }
}

/// A render target a pass opens with, for the `rt peek` line.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTarget {
    /// What the target is bound as ("colour", "depth").
    pub what: *const c_char,
    pub index: u32,
    pub serial: u64,
    pub target: i32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub memory: u64,
    /// The level and layers drawn.
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
    /// The image, all 0 without one.
    pub image_serial: u64,
    pub image_memory: u64,
    pub image_width: u32,
    pub image_height: u32,
    pub image_layers: u32,
    pub image_levels: u32,
}

#[derive(Default)]
pub(super) struct TexturePeeks {
    lines: i32,
}

impl TexturePeeks {
    /// Whether the lines of shader `key` are wanted now (0: a render target, with any key listed).
    fn on(&self, h: &PnVkbDiagHost, key: u64) -> bool {
        let Some(cfg) = h.cfg().map(|c| &c.draw) else {
            return false;
        };
        let all = cfg.tex_peek_all;
        if !all && cfg.tex_peek_nkeys == 0 {
            return false;
        }
        (all || key == 0 || listed(&cfg.tex_peek_keys, cfg.tex_peek_nkeys, key))
            && h.frame() >= h.log_from()
            && self.lines < h.log_lines(LINES)
    }

    fn wants(&mut self, h: &PnVkbDiagHost, seen: &mut Seen, key: u64, id: u64) -> bool {
        self.on(h, key) && seen.first(id) && take_line(&mut self.lines, h.log_lines(LINES))
    }

    pub fn wants_binding(&mut self, h: &PnVkbDiagHost, seen: &mut Seen, b: &Binding) -> bool {
        let id = b.key.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ u64::from(b.r.binding) << 48
            ^ u64::from(b.r.tid as u32) << 8
            ^ u64::from(b.bound != 0)
            ^ u64::from(b.stage) << 40;
        self.wants(h, seen, b.key, id)
    }

    pub fn target(&mut self, h: &PnVkbDiagHost, seen: &mut Seen, t: &PnVkbTarget, what: &CStr) {
        let id = t.serial.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ u64::from(t.level) << 56
            ^ u64::from(t.layer) << 40
            ^ u64::from(t.layers) << 24
            ^ u64::from(what.to_bytes_with_nul()[0]);
        if !self.wants(h, seen, 0, id) {
            return;
        }
        h.log(format!(
            "rt peek: frame {} {} {}: serial {} target {} format {} {}x{}x{} levels {} mem {}; drawn level {} layers {}+{}; image serial {} mem {} {}x{} layers {} levels {}",
            h.frame(),
            what.to_string_lossy(),
            t.index,
            t.serial,
            t.target,
            Hex(t.format.into()),
            t.width,
            t.height,
            t.depth,
            t.levels,
            Ptr(t.memory),
            t.level,
            t.layer,
            t.layers,
            t.image_serial,
            Ptr(t.image_memory),
            t.image_width,
            t.image_height,
            t.image_layers,
            t.image_levels
        ));
    }
}

pub(super) fn log_binding(h: &PnVkbDiagHost, b: &Binding) {
    let texture = h.text(h.texture_peek, b.r.tid, 400);
    let sampler = h.text(h.sampler_peek, b.r.sid, 300);
    h.log(format!(
        "tex peek: frame {} shader {:016x} stage {} binding {} shape {}{} texture ID {} sampler ID {} ({sampler}) view {}: {texture}",
        h.frame(),
        b.key,
        b.stage,
        b.r.binding,
        Hex(b.r.dim.into()),
        if b.storage { " (storage)" } else { "" },
        b.r.tid,
        b.r.sid,
        if b.bound != 0 { "made" } else { "none" }
    ));
}

/// A pass opens with this render target ([`super::PN_VKB_DIAG_TEX_PEEK`]).
///
/// # Safety
///
/// `t` is null or points to the target, whose `what` is null or a NUL-terminated text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_target(t: *const PnVkbTarget) {
    // SAFETY: as documented.
    let Some(t) = (unsafe { t.as_ref() }) else {
        return;
    };
    let what = if t.what.is_null() {
        c""
    } else {
        // SAFETY: as documented.
        unsafe { CStr::from_ptr(t.what) }
    };
    with(|h, d| d.textures.target(h, &mut d.seen, t, what));
}

/// The textures of a draw the `DM_VK_TEX_STATS` scan reads: parallel arrays of `cap` entries.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTexScan {
    /// The pixel shader.
    pub frag: u64,
    /// The draw's binding state, handed back to [`PnVkbDiagHost::segment_word`].
    pub state: *const c_void,
    /// The pixel shader's bindings.
    pub res: *const PnVkbRes,
    pub nres: c_int,
    /// The images (`vka_img *`), the bindings and the texture IDs.
    pub images: *mut *mut c_void,
    pub bindings: *mut c_int,
    pub ids: *mut c_int,
    pub cap: c_int,
}

/// What `DM_VK_TEX_STATS_TABLE` says: the table's storage binding, the uniform words (binding and word) that hold its base,
/// the records' bias and up to four record indices, and up to four byte offsets of handles in a record.
struct TableSpec {
    storage: i32,
    base: (i32, i32),
    bias: (i32, i32),
    index_binding: i32,
    index_words: Vec<i32>,
    offsets: Vec<i32>,
}

impl TableSpec {
    fn parse(s: &[u8]) -> Option<Self> {
        let mut at = 0;
        let mut number = |then: u8| {
            let v = strtol(s, &mut at);
            let ok = s.get(at) == Some(&then);
            at += 1;
            ok.then_some(v)
        };
        let storage = number(b',')?;
        let base = (number(b':')?, number(b',')?);
        let bias = (number(b':')?, number(b',')?);
        let index_binding = number(b':')?;
        let mut list = || {
            let mut out = Vec::new();
            loop {
                out.push(strtol(s, &mut at));
                if s.get(at) != Some(&b'/') || out.len() == 4 {
                    break;
                }
                at += 1;
            }
            let more = s.get(at) == Some(&b',');
            at += 1;
            (out, more)
        };
        let (index_words, more) = list();
        if !more {
            return None;
        }
        let (offsets, _) = list();
        Some(TableSpec {
            storage,
            base,
            bias,
            index_binding,
            index_words,
            offsets,
        })
    }
}

/// The scan's textures while the table's are added.
pub(super) struct Scan<'a> {
    pub h: &'a PnVkbDiagHost,
    pub frag: u64,
    pub state: *const c_void,
    pub res: &'a [PnVkbRes],
    pub images: &'a mut [*mut c_void],
    pub bindings: &'a mut [c_int],
    pub ids: &'a mut [c_int],
    pub n: usize,
}

impl Scan<'_> {
    fn new_texture(&self, id: i32) -> bool {
        // SAFETY: a query by ID.
        self.h.texstats_new.is_some_and(|f| unsafe { f(id) != 0 })
    }

    fn room(&self) -> bool {
        // SAFETY: a counter.
        self.h.texstats_room.is_some_and(|f| unsafe { f() != 0 })
    }

    /// The draw's own inputs: each texture once a frame, as several scanned draws share most of them.
    fn drop_scanned(&mut self) {
        let mut kept = 0;
        for i in 0..self.n {
            if self.new_texture(self.ids[i]) {
                self.images[kept] = self.images[i];
                self.bindings[kept] = self.bindings[i];
                self.ids[kept] = self.ids[i];
                kept += 1;
            }
        }
        self.n = kept;
    }

    /// A uniform word of the pixel stage: guest memory, or a driver segment the host fills (the table's base is c0's
    /// storage buffer table, a driver segment, so guest memory alone would not find it).
    fn word(&self, binding: i32, word: i32) -> Option<u32> {
        let at = u64::try_from(word).ok()?;
        let r = self.at(binding)?;
        let mut v = [0];
        let ok = match r.what {
            PN_VKB_RES_BUF => {
                (r.size == 0 || at * 4 + 4 <= r.size)
                    && self.h.read(r.addr.wrapping_add(at * 4), &mut v)
            }
            PN_VKB_RES_DRV => self.h.segment_word.is_some_and(|f| {
                // SAFETY: the state is the caller's, the result one word.
                unsafe { f(self.state, r.bank.into(), word, v.as_mut_ptr()) != 0 }
            }),
            _ => false,
        };
        ok.then_some(v[0])
    }

    fn at(&self, binding: i32) -> Option<&PnVkbRes> {
        self.res.iter().find(|r| i32::from(r.binding) == binding)
    }

    /// For the failure line: what the walk found at that binding.
    fn kind(&self, binding: i32) -> &'static str {
        const NAMES: [&str; 11] = [
            "null",
            "buffer",
            "c1",
            "support",
            "driver segment",
            "texture",
            "image",
            "buffer texture",
            "gmem map",
            "gmem log",
            "shared spill",
        ];
        self.at(binding).map_or("absent", |r| {
            NAMES.get(usize::from(r.what)).unwrap_or(&"other")
        })
    }

    fn add_table(&mut self, t: &TableSpec) {
        let table = self
            .res
            .iter()
            .find(|r| r.what == PN_VKB_RES_BUF && i32::from(r.binding) == t.storage)
            .map(|r| r.addr);
        let base = self.word(t.base.0, t.base.1);
        let bias = self.word(t.bias.0, t.bias.1);
        let (Some(table), Some(base), Some(bias)) = (table, base, bias) else {
            if self.room() {
                let found = |ok: bool| if ok { "ok" } else { "missing" };
                self.h.log(format!(
                    "tex stats table: frame {} fragment {:016x}: not readable: storage binding {} {} ({}), base word {}:{} {} ({}), bias word {}:{} {} ({})",
                    self.h.frame(),
                    self.frag,
                    t.storage,
                    found(table.is_some()),
                    self.kind(t.storage),
                    t.base.0,
                    t.base.1,
                    found(base.is_some()),
                    self.kind(t.base.0),
                    t.bias.0,
                    t.bias.1,
                    found(bias.is_some()),
                    self.kind(t.bias.0)
                ));
            }
            return;
        };
        for (k, index) in t.index_words.iter().enumerate() {
            let Some(v) = self.word(t.index_binding, *index) else {
                continue;
            };
            let is_record = v & 0xC000_0000 == 0x8000_0000;
            let record = if is_record {
                u64::from((v & 0xF_FFFF).wrapping_add(bias) << 5)
            } else {
                0
            };
            let addr = table
                .wrapping_add(u64::from(base & 63))
                .wrapping_add(record);
            let mut w = [0u32; 8];
            let ok = self.h.read(addr, &mut w);
            let handles = self.add_record(k as i32, &t.offsets, ok.then_some(&w));
            if self.room() {
                self.h.log(format!(
                    "tex stats table: frame {} fragment {:016x} index {}:{index} = {} ({}), bias {}, base {}: record {} at {}{}: {}{handles}",
                    self.h.frame(),
                    self.frag,
                    t.index_binding,
                    Hex(v.into()),
                    if is_record { "a record" } else { "none: record 0" },
                    Hex(bias.into()),
                    Hex(base.into()),
                    Hex(record),
                    Hex(addr),
                    if ok { "" } else { " (not readable)" },
                    words(&w)
                ));
            }
        }
    }

    /// The handles of one record: their textures join the scan. Returns what the record's line says of them.
    fn add_record(&mut self, k: i32, offsets: &[i32], record: Option<&[u32; 8]>) -> String {
        const SIZE: usize = 200;
        let mut text = String::new();
        for off in offsets {
            if text.len() >= SIZE - 48 {
                break;
            }
            let handle = record.map_or(0, |w| word_at(w, *off));
            let (id, sampler) = ((handle & 0xF_FFFF) as i32, handle >> 20);
            text += &format!(
                "; +{off}: handle {} (texture ID {id} sampler {sampler})",
                Hex(handle.into())
            );
            if id == 0 || self.n >= self.ids.len() || !self.new_texture(id) {
                continue;
            }
            let mut state = [-1i32; 3];
            // SAFETY: the callback writes the three values.
            self.images[self.n] = self
                .h
                .texture_image
                .map_or(std::ptr::null_mut(), |f| unsafe {
                    f(id, state.as_mut_ptr())
                });
            let binding = 1000i32.wrapping_add(100 * k).wrapping_add(*off);
            self.bindings[self.n] = binding;
            self.ids[self.n] = id;
            self.n += 1;
            // SAFETY: a query by value.
            let new = |f: unsafe extern "C" fn(u64, c_int, c_int) -> c_int| unsafe {
                f(self.frag, binding, id) != 0
            };
            if self.h.texstats_desc_new.is_some_and(new) {
                let what = self.h.text(self.h.texture_desc, id, 320);
                self.h.log(format!(
                    "tex stats: fragment {:016x} table binding {binding} texture ID {id} sampler {sampler}: {what}; image inited {} gpu_owned {} track {}",
                    self.frag, state[0], state[1], state[2]
                ));
            }
        }
        cut(&mut text, SIZE);
        text
    }
}

/// The word at a byte offset of a record, 0 outside it.
fn word_at(w: &[u32; 8], offset: i32) -> u32 {
    let bytes: Vec<u8> = w.iter().flat_map(|w| w.to_ne_bytes()).collect();
    usize::try_from(offset)
        .ok()
        .and_then(|o| bytes.get(o..o + 4)?.try_into().ok())
        .map_or(0, u32::from_ne_bytes)
}

/// Drops the textures already scanned in this frame from a draw's `n` and adds the record table's
/// (`DM_VK_TEX_STATS_TABLE`), up to `cap`. Returns how many there are now.
///
/// # Safety
///
/// `s` is null or points to a scan whose arrays have the lengths it gives.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_tex_scan(s: *const PnVkbTexScan, n: c_int) -> c_int {
    // SAFETY: as documented.
    let (Some(h), Some(s)) = (HOST.get(), unsafe { s.as_ref() }) else {
        return n;
    };
    let len = |n: c_int, null: bool| if null { 0 } else { n.max(0) as usize };
    let lists = s.images.is_null() || s.bindings.is_null() || s.ids.is_null();
    let cap = len(s.cap, lists);
    if cap == 0 {
        return n;
    }
    // SAFETY: as documented; the lengths are 0 for null pointers.
    let scan = unsafe {
        Scan {
            h,
            frag: s.frag,
            state: s.state,
            res: match s.res.is_null() {
                true => &[],
                false => std::slice::from_raw_parts(s.res, len(s.nres, false)),
            },
            images: std::slice::from_raw_parts_mut(s.images, cap),
            bindings: std::slice::from_raw_parts_mut(s.bindings, cap),
            ids: std::slice::from_raw_parts_mut(s.ids, cap),
            n: len(n, false).min(cap),
        }
    };
    // no lock here: making a texture's image may record commands, which the range watch looks at
    catch_unwind(AssertUnwindSafe(|| {
        let mut spec = [0u8; 160];
        // SAFETY: the buffer's own length.
        unsafe {
            pn_rt_config_live_str(
                PnConfigStrId::TexStatsTable,
                spec.as_mut_ptr().cast(),
                spec.len(),
            );
        }
        tex_scan(scan, &spec)
    }))
    .unwrap_or(n)
}

pub(super) fn tex_scan(mut scan: Scan, spec: &[u8]) -> c_int {
    scan.drop_scanned();
    let end = spec.iter().position(|b| *b == 0).unwrap_or(spec.len());
    if end > 0 {
        if let Some(t) = TableSpec::parse(&spec[..end]) {
            scan.add_table(&t);
        }
    }
    scan.n as c_int
}
