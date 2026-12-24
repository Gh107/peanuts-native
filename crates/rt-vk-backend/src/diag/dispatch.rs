// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whose work a frame's dispatches are.
//!
//! The census counts every dispatch by shader key and the game's call site, whatever the switches say, and logs the most
//! frequent ones with the replay's statistics.
//!
//! `DM_VK_DISP_OBJ=<hex key>[,…]` or `1`: per shader the distinct sets of buffers it runs on ("objects"), their ages and
//! the first 8 words of the first storage buffer, every 600 frames (a particle system that is never freed shows as objects
//! that only grow older).

use super::cfmt::{Hex, cut, words};
use super::{HOST, PN_VKB_DESC_STORAGE_BUFFER, PN_VKB_RES_BUF, PnVkbDiagHost, PnVkbRes, with};
use std::ffi::{CStr, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

const CENSUS: usize = 256;

/// One shader and call site; `n` 0 = free.
struct Site {
    key: AtomicU64,
    caller: AtomicU64,
    n: AtomicU64,
    groups: AtomicU64,
}

/// Only the replay thread counts and reads, so plain loads and stores do; atomics because it is a static.
pub(super) struct Census {
    sites: [Site; CENSUS],
    dropped: AtomicU64,
    since: AtomicU64,
}

static CENSUS_NOW: Census = Census::new();

fn add(a: &AtomicU64, v: u64) {
    a.store(a.load(Relaxed).wrapping_add(v), Relaxed);
}

impl Census {
    pub const fn new() -> Self {
        Census {
            sites: [const {
                Site {
                    key: AtomicU64::new(0),
                    caller: AtomicU64::new(0),
                    n: AtomicU64::new(0),
                    groups: AtomicU64::new(0),
                }
            }; CENSUS],
            dropped: AtomicU64::new(0),
            since: AtomicU64::new(0),
        }
    }

    pub fn count(&self, key: u64, caller: u64, groups: u64) {
        let h =
            (key ^ caller.wrapping_mul(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0xff51_afd7_ed55_8ccd);
        for k in 0..CENSUS {
            let s = &self.sites[((h >> 56) as usize + k) % CENSUS];
            if s.n.load(Relaxed) == 0 {
                s.key.store(key, Relaxed);
                s.caller.store(caller, Relaxed);
            } else if s.key.load(Relaxed) != key || s.caller.load(Relaxed) != caller {
                continue;
            }
            add(&s.n, 1);
            add(&s.groups, groups);
            return;
        }
        add(&self.dropped, 1);
    }

    pub fn log(&self, h: &PnVkbDiagHost, frame: u64, settled: u64, not_needed: u64) {
        let frames = frame.saturating_sub(self.since.swap(frame, Relaxed));
        let mut all = self.dropped.swap(0, Relaxed);
        let mut top: Vec<[u64; 4]> = Vec::new();
        for s in &self.sites {
            let n = s.n.swap(0, Relaxed);
            let groups = s.groups.swap(0, Relaxed);
            if n != 0 {
                all += n;
                top.push([n, groups, s.key.load(Relaxed), s.caller.load(Relaxed)]);
            }
        }
        if frames == 0 || all == 0 {
            return;
        }
        top.sort_by_key(|s| std::cmp::Reverse(s[0]));
        let a_frame = |n: u64| n as f64 / frames as f64;
        let mut line = format!(
            "dispatches up to frame {frame}: {:.1} a frame; barriers after them recorded {:.1} a frame, not needed {:.1} (DM_VK_DISPATCH_ORDER); most:",
            a_frame(all),
            a_frame(settled),
            a_frame(not_needed)
        );
        for (i, [n, groups, key, caller]) in top.iter().take(6).enumerate() {
            let (module, offset) = module_at(h, *caller);
            line += &format!(
                "{} {key:016x} from {module}+{} {:.1} a frame ({:.0} groups each)",
                if i > 0 { "," } else { "" },
                Hex(offset),
                a_frame(*n),
                *groups as f64 / *n as f64
            );
        }
        cut(&mut line, 900);
        h.log(line);
    }
}

fn module_at(h: &PnVkbDiagHost, addr: u64) -> (String, u64) {
    let mut name = c"?".as_ptr();
    let mut offset = addr;
    if let Some(f) = h.module_at {
        // SAFETY: the callback writes both or neither.
        unsafe { f(addr, &mut name, &mut offset) };
    }
    if name.is_null() {
        return ("(null)".into(), offset);
    }
    // SAFETY: the module's name, or the text above.
    let name = unsafe { CStr::from_ptr(name) };
    (name.to_string_lossy().into_owned(), offset)
}

const SLOTS: usize = 1 << 16;
const PROBES: u64 = 256;
const SHADERS: usize = 256;
const TOP: usize = 6;
const EVERY: u64 = 600;

/// One shader on one set of storage buffers (`kind` 0), or of storage and uniform buffers (1).
#[derive(Clone, Copy, Default)]
struct Object {
    key: u64,
    id: u64,
    /// The first storage buffer.
    addr: u64,
    first: u64,
    last: u64,
    dispatches: u64,
    /// `dispatches` and the first buffer's words when the last line was logged.
    dispatches_then: u64,
    words: [u32; 8],
    words_then: [u32; 8],
    used: bool,
    kind: usize,
    seen: bool,
}

#[derive(Clone, Copy, Default)]
struct ShaderObjects {
    key: u64,
    dispatches: u64,
    live: [u64; 2],
    born: [u64; 2],
    gone: [u64; 2],
    ages: [u64; 3],
    changed: u64,
    zero: u64,
    oldest: Option<Object>,
}

#[derive(Default)]
pub(super) struct Objects {
    /// Whether the switch is read, and the shaders followed.
    ready: bool,
    all: bool,
    keys: Vec<u64>,
    /// Open addressing; empty = nothing is followed.
    table: Vec<Object>,
    since: u64,
    full: u64,
    waits: [u64; 5],
}

fn mix(h: u64, v: u64) -> u64 {
    let v = v
        .wrapping_add(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(h << 6)
        .wrapping_add(h >> 2);
    (h ^ v).wrapping_mul(0xff51_afd7_ed55_8ccd)
}

/// A free table, empty when there is no memory for it.
fn new_table() -> Vec<Object> {
    let mut t = Vec::new();
    if t.try_reserve_exact(SLOTS).is_ok() {
        t.resize(SLOTS, Object::default());
    }
    t
}

/// The object's slot or the free one it would take.
fn slot(table: &mut [Object], key: u64, id: u64, kind: usize) -> Option<&mut Object> {
    let h = mix(mix(key, id), kind as u64);
    let i = (0..PROBES)
        .map(|k| h.wrapping_add(k) as usize % SLOTS)
        .find(|i| {
            table
                .get(*i)
                .is_some_and(|o| !o.used || (o.key == key && o.id == id && o.kind == kind))
        })?;
    table.get_mut(i)
}

impl Objects {
    fn follows(&mut self, h: &PnVkbDiagHost, key: u64) -> bool {
        if !self.ready {
            let Some(c) = h.cfg().map(|c| &c.draw) else {
                return false;
            };
            self.ready = true;
            self.all = c.disp_obj_all;
            self.keys = c.disp_obj_keys[..(c.disp_obj_nkeys as usize).min(64)].to_vec();
            if self.all || !self.keys.is_empty() {
                self.table = new_table();
            }
            if !self.table.is_empty() {
                h.log(format!(
                    "dispatch objects (DM_VK_DISP_OBJ): {}, a line every 600 frames",
                    if self.all {
                        "every compute shader"
                    } else {
                        "the shaders listed"
                    }
                ));
            }
        }
        !self.table.is_empty() && (self.all || self.keys.contains(&key))
    }

    pub fn note(&mut self, h: &PnVkbDiagHost, key: u64, res: &[PnVkbRes]) {
        if !self.follows(h, key) {
            return;
        }
        let frame = h.frame();
        let (mut storage, mut uniform) = (1, 1);
        let mut lowest: Option<(u16, u64)> = None;
        for r in res.iter().filter(|r| r.what == PN_VKB_RES_BUF) {
            if r.desc == PN_VKB_DESC_STORAGE_BUFFER {
                storage = mix(mix(storage, r.addr), r.size);
                if lowest.is_none_or(|(b, _)| r.binding < b) {
                    lowest = Some((r.binding, r.addr));
                }
            } else {
                uniform = mix(uniform, r.addr);
            }
        }
        let addr = lowest.map_or(0, |(_, addr)| addr);
        for (kind, id) in [storage, mix(storage, uniform)].into_iter().enumerate() {
            let Some(o) = slot(&mut self.table, key, id, kind) else {
                self.full += 1;
                continue;
            };
            if !o.used {
                *o = Object {
                    used: true,
                    key,
                    id,
                    kind,
                    addr,
                    first: frame,
                    ..Object::default()
                };
            }
            o.last = frame;
            o.dispatches += 1;
            if kind == 0 && addr != 0 && !h.read(addr, &mut o.words) {
                o.words = [0; 8];
            }
        }
    }

    pub fn census(&mut self, h: &PnVkbDiagHost, frame: u64, waits: [u64; 5]) {
        if self.table.is_empty() || frame < self.since + EVERY {
            return;
        }
        let since = self.since;
        let mut shaders = self.by_shader(frame);
        // the shaders with the most dispatches since the last line
        for a in 0..TOP.min(shaders.len()) {
            let mut most = a;
            for b in a + 1..shaders.len() {
                if shaders[b].dispatches > shaders[most].dispatches {
                    most = b;
                }
            }
            shaders.swap(a, most);
            if shaders[a].dispatches == 0 {
                break;
            }
            h.log(shaders[a].line(since, frame));
        }
        let s: [u64; 5] = std::array::from_fn(|i| waits[i].wrapping_sub(self.waits[i]));
        h.log(format!(
            "dispatch objects: SyncWait in frames {since}-{frame}: {} already signaled, {} satisfied after a wait, {} timed out on a fenced sync, {} on a sync never fenced; QueueFinish {}; {} objects not kept (table full)",
            s[0], s[1], s[2], s[3], s[4], self.full
        ));
        self.waits = waits;
        self.full = 0;
        self.keep_live();
        self.since = frame;
    }

    fn by_shader(&self, frame: u64) -> Vec<ShaderObjects> {
        let mut shaders: Vec<ShaderObjects> = Vec::new();
        for o in self.table.iter().filter(|o| o.used) {
            let j = match shaders.iter().position(|s| s.key == o.key) {
                Some(j) => j,
                None if shaders.len() == SHADERS => continue,
                None => {
                    shaders.push(ShaderObjects {
                        key: o.key,
                        ..Default::default()
                    });
                    shaders.len() - 1
                }
            };
            let s = &mut shaders[j];
            if o.last <= self.since {
                s.gone[o.kind] += 1; // ran in the window before, not in this one
                continue;
            }
            s.live[o.kind] += 1;
            s.born[o.kind] += u64::from(o.first > self.since);
            if o.kind != 0 {
                continue;
            }
            s.dispatches += o.dispatches - o.dispatches_then;
            let age = match frame - o.first.min(frame) {
                0..3_600 => 0,
                3_600..36_000 => 1,
                _ => 2,
            };
            s.ages[age] += 1;
            s.changed += u64::from(o.seen && o.words != o.words_then);
            s.zero += u64::from(o.words == [0; 8]);
            if s.oldest.is_none_or(|old| o.first < old.first) {
                s.oldest = Some(*o);
            }
        }
        shaders
    }

    /// Objects that did not run in this window are dropped; the rest move into a fresh table (open addressing keeps no
    /// holes), their words kept as this line's.
    fn keep_live(&mut self) {
        let mut fresh = new_table();
        if fresh.is_empty() {
            self.table.fill(Object::default());
            return;
        }
        for o in self.table.iter().filter(|o| o.used && o.last > self.since) {
            if let Some(to) = slot(&mut fresh, o.key, o.id, o.kind) {
                *to = Object {
                    seen: true,
                    dispatches_then: o.dispatches,
                    words_then: o.words,
                    ..*o
                };
            }
        }
        self.table = fresh;
    }
}

impl ShaderObjects {
    fn line(&self, since: u64, frame: u64) -> String {
        let old = self.oldest.unwrap_or_default();
        let [young, older, oldest] = self.ages;
        format!(
            "dispatch objects of {:016x}, frames {since}-{frame}: {:.1} dispatches a frame; by storage buffers {} objects ran ({} new, {} stopped since the last line; {young} under 3,600 frames old, {older} up to 36,000, {oldest} older; first words changed since the last line in {}, all zero in {}); by storage and uniform buffers {} ran ({} new, {} stopped); oldest: storage {} from frame {}, {} dispatches, words {}",
            self.key,
            self.dispatches as f64 / (frame - since) as f64,
            self.live[0],
            self.born[0],
            self.gone[0],
            self.changed,
            self.zero,
            self.live[1],
            self.born[1],
            self.gone[1],
            Hex(old.addr),
            old.first,
            old.dispatches,
            words(&old.words)
        )
    }
}

/// Counts a recorded dispatch: its shader, the game's call site and its workgroups (0 = the GPU knows). Always on, and only
/// a table lookup.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_dispatch(key: u64, caller: u64, groups: u64) {
    CENSUS_NOW.count(key, caller, groups);
    super::overlap::dispatched();
    crate::exec::times::dispatched(key);
}

/// Logs the dispatches since the last call by shader and call site, and starts over. `settled` barriers after a dispatch
/// were recorded, `not_needed` were not.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_dispatch_census(frame: u64, settled: u64, not_needed: u64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(h) = HOST.get() {
            CENSUS_NOW.log(h, frame, settled, not_needed);
        }
    }));
}

/// A dispatch runs on these bindings ([`super::PN_VKB_DIAG_DISP_OBJ`]).
///
/// # Safety
///
/// `r` is null or points to `n` bindings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_objects(key: u64, r: *const PnVkbRes, n: c_int) {
    let res = match usize::try_from(n) {
        // SAFETY: as documented.
        Ok(n) if !r.is_null() => unsafe { std::slice::from_raw_parts(r, n) },
        _ => &[],
    };
    with(|h, d| d.objects.note(h, key, res));
}

/// Logs the dispatch objects every 600 frames. `waits` are the game's sync waits so far: already signaled, satisfied after
/// a wait, timed out on a fenced sync, on a sync never fenced, and `nvnQueueFinish` calls.
///
/// # Safety
///
/// `waits` is null or points to 5 counters.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_objects_census(frame: u64, waits: *const u64) {
    let waits = if waits.is_null() {
        [0; 5]
    } else {
        // SAFETY: as documented; an array has its elements' alignment.
        unsafe { *waits.cast::<[u64; 5]>() }
    };
    with(|h, d| d.objects.census(h, frame, waits));
}
