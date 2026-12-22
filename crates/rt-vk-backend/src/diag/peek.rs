// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_SB_PEEK=<hex key>[,…]`: the storage buffers those shaders may write, as the CPU sees them when the draw or
//! dispatch is recorded and again once its submission has completed, to follow sums a shader leaves for the CPU (agl's
//! scene analysis). The first `DM_VK_LOG_LINES` (default 200) lines from frame `DM_VK_LOG_FROM` (default 0) are logged.
//!
//! `DM_VK_UB_PEEK=<hex key>[,…]`: the uniform buffers those shaders' draws and dispatches bind from guest memory: 16
//! words from word `words=` (default 0) as hex and float, to check a pass's parameters (a tone map's curve, a colour
//! matrix). With `reread` they are read again once the submission has completed, to tell words the game wrote after the
//! draw was recorded from words it never wrote.
//!
//! `DM_VK_SB_WATCH=1` with `DM_VK_SB_PEEK`: the storage buffers the peeked shaders may write are watched, and every other
//! shader's uniform or storage binding over one of them is logged once, to find who consumes what they leave. Reads
//! through raw global memory or loaded addresses are not seen.
//!
//! `DM_VK_PEEK_DUMP=<dir>` with either peek: the bytes of each distinct buffer a peeked shader binds, written to a file at
//! its first sight, to run the shader on the host with its real inputs (`packer/spv_mesh_run.py`).
//!
//! `DM_VK_GMEM_REACH=<MiB>` with `DM_VK_SB_PEEK`: each 64-bit word of a peeked buffer's first 32 words that lies in a
//! placed segment is taken as a pointer the shader loads (raw global memory), and it and the given MiB after it are
//! classified as the shader's table search finds them: in no segment, by the hint of the 2 MiB chunk, or by a search;
//! entries up to 63 also by the 6-step search of libraries built before the search ran over the whole table.

use super::cfmt::{Hex, floats, words};
use super::textures::Seen;
use super::{
    Binding, PN_VKB_DIAG_GMEM_REACH, PN_VKB_DIAG_PEEK_DUMP, PN_VKB_DIAG_SB_PEEK,
    PN_VKB_DIAG_SB_WATCH, PN_VKB_DIAG_UB_PEEK, PN_VKB_RES_WRITE, PnVkbDiagHost, listed, take_line,
};
use rt_config::{PnConfigStrId, pn_rt_config_str};
use std::ffi::CStr;
use std::fs::File;
use std::io::Write;
use std::sync::atomic::Ordering::Relaxed;

const LINES: i32 = 200;
const MAX_WORDS: usize = 160;
const MAX_WATCHED: usize = 64;
const MAX_DUMPS: usize = 64;
const DUMP_BYTES: u64 = 64 << 20;
const DUMP_STEP: usize = 1 << 20;
/// Entries of the global memory table (`DMSH_GMEM_MAP_ENTRIES`).
pub const PN_VKB_GMEM_ENTRIES: usize = 8192;
/// The guest memory one of its hints covers, as a shift (`DMSH_GMEM_HINT_SHIFT`).
pub const PN_VKB_GMEM_HINT_SHIFT: u32 = 21;
const GMEM_INDEX_BITS: u32 = 13;

/// One buffer named in a submission, read again when it completes.
struct Peek {
    key: u64,
    addr: u64,
    size: u64,
    frame: u64,
    fence: u64,
    stage: u32,
    binding: u16,
    flags: u8,
    uniform: bool,
    n: usize,
    w: [u32; MAX_WORDS],
}

struct Watched {
    key: u64,
    lo: u64,
    hi: u64,
}

#[derive(Default)]
pub(super) struct Peeks {
    lines: i32,
    /// This submission's.
    open: Vec<Peek>,
    /// Those of the submissions under way.
    sent: Vec<Peek>,
    watched: Vec<Watched>,
    dumped: Vec<(u64, u64)>,
}

impl Peeks {
    pub fn buffer(&mut self, h: &PnVkbDiagHost, seen: &mut Seen, mask: u32, b: &Binding) {
        if b.storage && mask & PN_VKB_DIAG_SB_PEEK != 0 {
            self.storage(h, mask, b);
        }
        if !b.storage && mask & PN_VKB_DIAG_UB_PEEK != 0 {
            self.uniform(h, mask, b);
        }
        self.watch_use(h, seen, b);
    }

    pub fn commit(&mut self, fence: u64) -> bool {
        let any = !self.open.is_empty();
        // the newest first, the order the completion always logged them in
        for mut p in self.open.drain(..).rev() {
            p.fence = fence;
            self.sent.push(p);
        }
        any
    }

    pub fn done(&mut self, h: &PnVkbDiagHost, fence: u64) {
        let (mine, rest) = std::mem::take(&mut self.sent)
            .into_iter()
            .partition(|p| p.fence == fence);
        self.sent = rest;
        for mut p in mine {
            if h.read(p.addr, &mut p.w[..p.n]) && self.room(h) {
                self.log(h, &p, "done");
            }
        }
    }

    fn room(&mut self, h: &PnVkbDiagHost) -> bool {
        take_line(&mut self.lines, h.log_lines(LINES))
    }

    fn storage(&mut self, h: &PnVkbDiagHost, mask: u32, b: &Binding) {
        let hit = h
            .cfg()
            .is_some_and(|c| listed(&c.draw.sb_peek_keys, c.draw.sb_peek_nkeys, b.key));
        if !hit {
            return;
        }
        if mask & PN_VKB_DIAG_SB_WATCH != 0 {
            self.watch_add(h, b);
        }
        if mask & PN_VKB_DIAG_PEEK_DUMP != 0 {
            self.dump(h, b);
        }
        if self.lines >= h.log_lines(LINES) || h.frame() < h.log_from() {
            return; // not yet: the lines are kept for the frames asked for
        }
        let n = match b.r.size {
            1..256 => b.r.size as usize / 4,
            _ => 64,
        };
        let Some(p) = Peek::read(h, b, n) else {
            return;
        };
        if self.room(h) {
            self.log(h, &p, "recorded");
            if mask & PN_VKB_DIAG_GMEM_REACH != 0 {
                gmem_reach(h, &p);
            }
        }
        self.open.push(p);
    }

    fn uniform(&mut self, h: &PnVkbDiagHost, mask: u32, b: &Binding) {
        let Some(cfg) = h.cfg().map(|c| &c.draw) else {
            return;
        };
        if !listed(&cfg.ub_peek_keys, cfg.ub_peek_nkeys, b.key) {
            return;
        }
        if mask & PN_VKB_DIAG_PEEK_DUMP != 0 {
            self.dump(h, b);
        }
        if h.frame() < h.log_from() {
            return;
        }
        let windows = cfg.ub_peek_nwords.clamp(1, 8) as usize;
        for at in &cfg.ub_peek_words[..windows] {
            if !self.room(h) {
                return;
            }
            let (frame, key, stage, r) = (h.frame(), b.key, b.stage, b.r);
            let head = format!(
                "ub peek: frame {frame} shader {key:016x} stage {stage} binding {} addr {}",
                r.binding,
                Hex(r.addr)
            );
            let mut w = [0u32; 16];
            // a negative window lies before the buffer
            if !h.read(r.addr.wrapping_add_signed(i64::from(*at) * 4), &mut w) {
                h.log(format!("{head}: not readable"));
                return;
            }
            h.log(format!(
                "{head} size {} words {at}-{} {}",
                Hex(r.size),
                at.wrapping_add(15),
                sixteen(&w)
            ));
        }
        if cfg.ub_peek_reread {
            let n = match b.r.size / 4 {
                0 if b.r.size == 0 => MAX_WORDS,
                n => n.min(MAX_WORDS as u64) as usize,
            };
            if let Some(mut p) = Peek::read(h, b, n) {
                p.uniform = true;
                self.open.push(p);
            }
        }
    }

    /// One line per `words=` window; the caller counted the first.
    fn log(&mut self, h: &PnVkbDiagHost, p: &Peek, when: &str) {
        let mut at = [0i32; 8];
        let mut n = 1;
        if let Some(c) = h.cfg().map(|c| &c.draw) {
            let (words, count) = if p.uniform {
                (&c.ub_peek_words, c.ub_peek_nwords)
            } else {
                (&c.sb_peek_words, c.sb_peek_nwords)
            };
            if count >= 1 {
                n = count.min(8) as usize;
                at[..n].copy_from_slice(&words[..n]);
            }
        }
        for (i, at) in at[..n].iter().enumerate() {
            if i > 0 && !self.room(h) {
                break;
            }
            h.log(p.line(when, *at));
        }
    }

    fn watch_add(&mut self, h: &PnVkbDiagHost, b: &Binding) {
        let on = h.live().is_some_and(|l| l.sb_watch.load(Relaxed));
        if !on || b.r.flags & PN_VKB_RES_WRITE == 0 {
            return;
        }
        let (lo, hi) = range(b, 256);
        let known = self.watched.iter().any(|w| w.lo == lo && w.hi == hi);
        if known || self.watched.len() >= MAX_WATCHED {
            return;
        }
        let key = b.key;
        self.watched.push(Watched { key, lo, hi });
        h.log(format!(
            "sb watch: shader {key:016x} binding {} writes {}-{}: watched",
            b.r.binding,
            Hex(lo),
            Hex(hi)
        ));
    }

    fn watch_use(&self, h: &PnVkbDiagHost, seen: &mut Seen, b: &Binding) {
        let (lo, hi) = range(b, 65536);
        for (i, w) in self.watched.iter().enumerate() {
            if w.key == b.key || lo >= w.hi || hi <= w.lo {
                continue;
            }
            let id = b.key.wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ u64::from(b.r.binding) << 48
                ^ (i as u64) << 32
                ^ u64::from(b.stage) << 40
                ^ u64::from(b.storage);
            if !seen.first(!id) {
                continue;
            }
            let how = if b.storage {
                "storage"
            } else if in_place(h, b) {
                "uniform (in place)"
            } else {
                "uniform (a copy of the CPU's bytes)"
            };
            h.log(format!(
                "sb watch: frame {} shader {:016x} stage {} binding {} {how} {} size {} flags {} reads what {:016x} writes at {}-{}",
                h.frame(),
                b.key,
                b.stage,
                b.r.binding,
                Hex(b.r.addr),
                Hex(b.r.size),
                Hex(b.r.flags.into()),
                w.key,
                Hex(w.lo),
                Hex(w.hi)
            ));
        }
    }

    /// Writes `<dir>/<key>_st<stage>_b<binding>_<ub|sb>_<address>_<size>.bin`: a buffer up to 64 MiB, at most 64 files.
    fn dump(&mut self, h: &PnVkbDiagHost, b: &Binding) {
        let (addr, size) = (b.r.addr, b.r.size);
        let dir = pn_rt_config_str(PnConfigStrId::PeekDump);
        if size == 0 || dir.is_null() {
            return;
        }
        // SAFETY: the configuration's strings are NUL-terminated and live as long as the process.
        let dir = unsafe { CStr::from_ptr(dir) }.to_string_lossy();
        if dir.is_empty() {
            return;
        }
        if self.dumped.contains(&(addr, size)) || self.dumped.len() >= MAX_DUMPS {
            return;
        }
        self.dumped.push((addr, size));
        self::dump(h, &dir, b);
    }
}

impl Peek {
    fn read(h: &PnVkbDiagHost, b: &Binding, n: usize) -> Option<Peek> {
        let mut p = Peek {
            key: b.key,
            addr: b.r.addr,
            size: b.r.size,
            frame: h.frame(),
            fence: 0,
            stage: b.stage,
            binding: b.r.binding,
            flags: b.r.flags,
            uniform: false,
            n,
            w: [0; MAX_WORDS],
        };
        h.read(p.addr, &mut p.w[..n]).then_some(p)
    }

    fn line(&self, when: &str, at: i32) -> String {
        // a window that does not fit shows the first words
        let window = |len: usize| {
            usize::try_from(at)
                .ok()
                .filter(|at| at.saturating_add(len) <= self.n)
                .unwrap_or(0)
        };
        let Peek {
            key,
            frame,
            stage,
            binding,
            ..
        } = self;
        let what = format!("frame {frame} shader {key:016x} stage {stage} binding {binding}");
        let (addr, size) = (Hex(self.addr), Hex(self.size));
        if self.uniform {
            let at = window(16);
            let mut w = [0; 16];
            w.copy_from_slice(&self.w[at..at + 16]);
            return format!(
                "ub peek {when}: {what} addr {addr} size {size} words {at}-{} {}",
                at + 15,
                sixteen(&w)
            );
        }
        let at = window(8);
        let w = &self.w[at..at + 8];
        format!(
            "sb peek {when}: {what} flags {} addr {addr} size {size} fence {}: {} of {} words non-zero; words {at}-{} {} ({})",
            Hex(self.flags.into()),
            self.fence,
            self.w[..self.n].iter().filter(|w| **w != 0).count(),
            self.n,
            at + 7,
            words(w),
            floats(w)
        )
    }
}

/// 16 words as hex, then as floats in rows of four.
fn sixteen(w: &[u32; 16]) -> String {
    let rows: Vec<String> = w.chunks(4).map(floats).collect();
    format!("{} ({})", words(w), rows.join(" | "))
}

/// The guest range of a binding; one bound without a size is taken as `unsized_len` bytes.
fn range(b: &Binding, unsized_len: u64) -> (u64, u64) {
    let len = if b.r.size == 0 { unsized_len } else { b.r.size };
    (b.r.addr, b.r.addr.wrapping_add(len))
}

/// Whether a uniform buffer is bound where it lies, not as a copy of the CPU's bytes.
fn in_place(h: &PnVkbDiagHost, b: &Binding) -> bool {
    // SAFETY: a lookup of the placed segments.
    let buffer = h.buffer_at.map_or(0, |f| unsafe { f(b.r.addr) });
    buffer != 0 && buffer == b.bound
}

fn dump(h: &PnVkbDiagHost, dir: &str, b: &Binding) {
    let (addr, size) = (b.r.addr, b.r.size);
    let path = format!(
        "{dir}/{:016x}_st{}_b{}_{}_{addr:x}_{size:x}.bin",
        b.key,
        b.stage,
        b.r.binding,
        if b.storage { "sb" } else { "ub" }
    );
    let Ok(mut file) = File::create(&path) else {
        h.log(format!("peek dump: cannot write {path}"));
        return;
    };
    let want = size.min(DUMP_BYTES);
    let mut done = 0;
    let mut buf = vec![0u8; DUMP_STEP.min(want as usize)];
    while done < want {
        let step = buf.len().min((want - done) as usize);
        if !h.read_bytes(addr.wrapping_add(done), &mut buf[..step]) {
            break;
        }
        let _ = file.write_all(&buf[..step]);
        done += step as u64;
    }
    h.log(format!("peek dump: {path}: {done} of {size} bytes"));
}

/// The placed segments and the hints the replay writes into the table for them.
struct GmemTable {
    lo: Vec<u64>,
    hi: Vec<u64>,
    hints: Vec<u32>,
}

impl GmemTable {
    fn new(h: &PnVkbDiagHost) -> Self {
        let max = PN_VKB_GMEM_ENTRIES - 1;
        let (mut lo, mut hi, mut bda) = (vec![0; max], vec![0; max], vec![0; max]);
        let n = h.chunks.map_or(0, |f| {
            // SAFETY: each array holds `max` entries.
            unsafe {
                f(
                    lo.as_mut_ptr(),
                    hi.as_mut_ptr(),
                    bda.as_mut_ptr(),
                    max as i32,
                )
            }
        });
        let n = usize::try_from(n).unwrap_or(0).min(max);
        lo.truncate(n);
        hi.truncate(n);
        let mut hints = vec![0u32; PN_VKB_GMEM_ENTRIES];
        for (i, (lo, hi)) in lo.iter().zip(&hi).enumerate() {
            let chunk = 1u64 << PN_VKB_GMEM_HINT_SHIFT;
            let first = lo.wrapping_add(chunk - 1) >> PN_VKB_GMEM_HINT_SHIFT;
            let last = (hi >> PN_VKB_GMEM_HINT_SHIFT).min(1 << (32 - GMEM_INDEX_BITS));
            for c in first..last {
                hints[c as usize % PN_VKB_GMEM_ENTRIES] =
                    (c as u32) << GMEM_INDEX_BITS | (i as u32 + 1);
            }
        }
        GmemTable { lo, hi, hints }
    }

    fn segment(&self, addr: u64) -> Option<usize> {
        let i = self.lo.partition_point(|lo| *lo <= addr).checked_sub(1)?;
        (addr < self.hi[i]).then_some(i)
    }
}

fn gmem_reach(h: &PnVkbDiagHost, p: &Peek) {
    let span = h.cfg().map_or(0, |c| c.draw.gmem_reach_mb);
    if span <= 0 {
        return;
    }
    let t = GmemTable::new(h);
    for w in (0..p.n.saturating_sub(1).min(32)).step_by(2) {
        let ptr = u64::from(p.w[w]) | u64::from(p.w[w + 1]) << 32;
        let Some(s0) = t.segment(ptr) else {
            continue;
        };
        let (mut none, mut hint, mut short, mut whole, mut max) = (0, 0, 0, 0, 0);
        for step in 0..u64::from(span.unsigned_abs()) << (20 - 16) {
            let a = ptr.wrapping_add(step << 16);
            let Some(s) = t.segment(a) else {
                none += 1;
                continue;
            };
            let chunk = a >> PN_VKB_GMEM_HINT_SHIFT;
            let e = s as u32 + 1;
            max = max.max(e);
            let hinted = (chunk as u32) << GMEM_INDEX_BITS | e;
            if t.hints[chunk as usize % PN_VKB_GMEM_ENTRIES] == hinted && a >> 32 < 256 {
                hint += 1;
            } else if e <= 63 {
                short += 1;
            } else {
                whole += 1;
            }
        }
        h.log(format!(
            "gmem reach: frame {} shader {:016x} binding {} word {w} pointer {}: table entry {} of {} (segment {}-{}); its {span} MiB in 64 KiB steps: {none} in no segment, {hint} by the hint, {short} by a 6-step search, {whole} only by the whole-table search (entries up to {max})",
            p.frame,
            p.key,
            p.binding,
            Hex(ptr),
            s0 + 1,
            t.lo.len(),
            Hex(t.lo[s0]),
            Hex(t.hi[s0]),
        ));
    }
}
