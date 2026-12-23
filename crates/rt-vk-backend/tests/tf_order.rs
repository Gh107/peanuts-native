// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_TF_PASS` against a model of memory: random lists of Begin, captures, Pause, Resume, End, inline updates and draws,
//! run through the functions the replay calls, once as if every copy were made at its End and once with the copies that wait.
//! Every read must find the same, and the check of mode 2 must stay silent; with the question [`pn_vkb_tf_blocked`] left out
//! it must not.

use rt_ir::{OP_DRAW, OP_UPDATE_UB};
use rt_rendergraph::*;
use rt_vk_backend::diag::*;
use rt_vk_backend::state::PnVkbState;
use rt_vk_backend::tf::*;
use std::collections::HashMap;
use std::ffi::{CStr, c_char};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, Once};

const BASE: u64 = 0x10_0000;
const BEGIN: i32 = 0;
const RESUME: i32 = 3;
/// `VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER`.
const UNIFORM: u8 = 6;

static RED: AtomicU32 = AtomicU32::new(0);
/// The tests count the red lines of the whole process.
static ONE: Mutex<()> = Mutex::new(());

/// (A full or unbound capture buffer is a red line too.)
unsafe extern "C" fn red(line: *const c_char) {
    // SAFETY: a NUL-terminated line.
    let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
    RED.fetch_add(line.contains("the order is broken").into(), Relaxed);
}

unsafe extern "C" fn every_time() -> i32 {
    i32::MAX
}

fn zeroed<T>() -> Box<T> {
    // SAFETY: used for plain integers, floats and bools: all zero is a value of each.
    unsafe { Box::new(std::mem::zeroed()) }
}

struct Model {
    q: Box<PnRgTfQueue>,
    t: PnVkbTf,
    state: Box<PnVkbState>,
    /// Memory in words: with each copy made at its End, and with those that wait made at the pass's end.
    now: Vec<u32>,
    late: Vec<u32>,
    /// Words of captures without an End yet: what a read finds there is the game's own risk.
    open: Vec<bool>,
    /// What the queued copies hold, by their source.
    staging: HashMap<u64, Vec<u32>>,
    stamp: u32,
    seed: u64,
    /// Ask before a capture joins the pass; off to see that the check finds it.
    ask: bool,
    wrong: u32,
    joined: u32,
}

impl Model {
    fn new(words: usize, seed: u64, ask: bool) -> Self {
        static HOST: Once = Once::new();
        HOST.call_once(|| {
            let host = PnVkbDiagHost {
                red: Some(red),
                red_repeat: Some(every_time),
                ..PnVkbDiagHost::default()
            };
            // SAFETY: the callbacks live as long as the process.
            unsafe { pn_vkb_diag_init(&host) };
        });
        let mut q = zeroed::<PnRgTfQueue>();
        // SAFETY: valid.
        unsafe { pn_rg_tf_begin(&mut *q, 2, false) };
        Self {
            q,
            t: PnVkbTf::default(),
            state: zeroed(),
            now: vec![0; words],
            late: vec![0; words],
            open: vec![false; words],
            staging: HashMap::new(),
            stamp: 0,
            seed,
            ask,
            wrong: 0,
            joined: 0,
        }
    }

    fn below(&mut self, n: u64) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed % n
    }

    /// Up to `most` words somewhere: the address and the bytes.
    fn range(&mut self, most: u64) -> (u64, u64) {
        let len = 1 + self.below(most);
        let at = self.below(self.now.len() as u64 - len);
        (BASE + at * 4, len * 4)
    }

    fn words(addr: u64, size: u64) -> std::ops::Range<usize> {
        let at = (addr - BASE) as usize / 4;
        at..at + size as usize / 4
    }

    fn read(&mut self, (addr, size): (u64, u64)) {
        let same = |i: usize| self.now[i] == self.late[i] || self.open[i];
        self.wrong += u32::from(!Self::words(addr, size).all(same));
    }

    /// The pass ends: the copies are made.
    fn flush(&mut self) {
        for c in &self.q.copies[..self.q.n as usize] {
            let to = Self::words(c.dst, c.len);
            self.late[to].copy_from_slice(&self.staging[&c.src]);
        }
        self.staging.clear();
        // SAFETY: valid.
        unsafe { pn_rg_tf_reset(&mut *self.q) };
    }

    fn keeps(&mut self, op: u32, payload: [u64; 2], capture: bool) -> bool {
        // SAFETY: the two words are what these records are read for.
        self.q.ended == 0
            || unsafe { pn_rg_tf_keeps(&mut *self.q, op, payload.as_ptr().cast(), capture) }
    }

    /// A draw of `count` points into the buffers bound, reading a stream, indices, a uniform and a storage buffer.
    fn capture(&mut self, strides: [u16; 4], count: i32, reads: [(u64, u64); 4]) {
        let [stream, index, uniform, storage] = reads;
        self.state.nattr = 1;
        self.state.attr[0] = 1 | 5 << 27;
        (self.state.vbuf[5].addr, self.state.vbuf[5].size) = stream;
        let res =
            [(UNIFORM, uniform), (PN_VKB_DESC_STORAGE_BUFFER, storage)].map(|(desc, r)| PnVkbRes {
                what: PN_VKB_RES_BUF,
                desc,
                addr: r.0,
                size: r.1,
                ..PnVkbRes::default()
            });
        if !self.keeps(OP_DRAW, [0; 2], true) {
            self.flush();
        }
        // SAFETY: all valid.
        let made = unsafe {
            pn_vkb_tf_plan(
                &mut self.t,
                strides.as_ptr(),
                &*self.state,
                count,
                1,
                1,
                1 << 28,
                7,
            )
        };
        if !made {
            return;
        }
        // SAFETY: valid.
        if self.q.n != 0 && !unsafe { pn_rg_tf_room(&*self.q) } {
            self.flush();
        }
        if self.q.ended != 0 {
            // SAFETY: all valid, two bindings.
            let blocked = unsafe {
                pn_vkb_tf_blocked(
                    &mut *self.q,
                    &self.t,
                    &*self.state,
                    res.as_ptr(),
                    2,
                    false,
                    1 << 27,
                    index.0,
                    index.1,
                    false,
                )
            };
            if blocked && self.ask {
                self.flush();
            }
            self.joined += u32::from(self.q.ended != 0);
        }
        for r in reads {
            self.read(r);
            // SAFETY: valid.
            unsafe { pn_vkb_tf_check(&mut *self.q, r.0, r.1) };
        }
        for b in (0..4).filter(|&b| self.t.len[b] != 0) {
            self.stamp += 1;
            let (src, to) = (
                u64::from(self.stamp),
                Self::words(self.t.dst[b], self.t.len[b]),
            );
            self.now[to.clone()].fill(self.stamp);
            self.open[to.clone()].fill(true);
            self.staging.insert(src, vec![self.stamp; to.len()]);
            // SAFETY: valid.
            unsafe { pn_rg_tf_push(&mut *self.q, src, 0, self.t.dst[b], self.t.len[b]) };
        }
        // SAFETY: valid.
        unsafe {
            pn_vkb_tf_captured(&mut self.t);
            pn_rg_tf_captured(&mut *self.q, 0);
        }
    }

    fn state(&mut self, what: i32, control: u64) {
        // SAFETY: valid.
        if !unsafe { pn_vkb_tf_state(&mut self.t, what, control) } {
            return;
        }
        let mut words = [0u32; 8];
        // SAFETY: 32 bytes to write.
        unsafe { pn_vkb_tf_control(&self.t, words.as_mut_ptr().cast()) };
        self.open.fill(false);
        let to = Self::words(control, 32);
        self.now[to.clone()].copy_from_slice(&words);
        self.stamp += 1;
        let c = PnRgTfCopy {
            src: self.stamp.into(),
            off: 0,
            dst: control,
            len: 32,
        };
        self.staging.insert(c.src, words.to_vec());
        // SAFETY: valid.
        if !unsafe { pn_rg_tf_end(&mut *self.q, &c) } {
            self.flush();
            self.late[to].copy_from_slice(&words);
        }
    }

    fn update(&mut self, (addr, size): (u64, u64)) {
        let to = Self::words(addr, size);
        if self.open[to.clone()].contains(&true) {
            return; // between a capture and its End, as without the switch
        }
        if !self.keeps(OP_UPDATE_UB, [addr, size], false) {
            self.flush();
        }
        self.stamp += 1;
        self.now[to.clone()].fill(self.stamp);
        self.late[to].fill(self.stamp);
    }

    fn draw(&mut self, r: (u64, u64)) {
        if !self.keeps(OP_DRAW, [0; 2], false) {
            self.flush();
        }
        self.read(r);
        // SAFETY: valid.
        unsafe { pn_vkb_tf_check(&mut *self.q, r.0, r.1) };
    }

    /// Random records, then the pass's end.
    fn run(&mut self, records: u32) {
        for _ in 0..records {
            match self.below(16) {
                0..=7 => {
                    let strides = [4, 8, 0, 12].map(|s| if self.below(3) == 0 { 0 } else { s });
                    if self.below(3) == 0 {
                        for b in 0..4 {
                            let (addr, size) = self.range(24);
                            self.state.tf[b] = [b as u64, addr, size];
                        }
                    }
                    let reads = [0; 4].map(|_| self.range(4));
                    let count = 1 + self.below(4) as i32;
                    self.capture(strides, count, reads);
                }
                n @ 8..=12 => {
                    // Begin, End, Pause, Resume, with one of three control buffers
                    let what = [BEGIN, 1, 1, 2, RESUME][n as usize - 8];
                    let control = BASE + 32 * self.below(3);
                    self.state(what, control);
                }
                13 | 14 => {
                    let r = self.range(6);
                    self.update(r);
                }
                _ => {
                    let r = self.range(6);
                    self.draw(r);
                }
            }
        }
        self.flush();
        let ends = self.now.iter().zip(&self.late).zip(&self.open);
        self.wrong += u32::from(!ends.into_iter().all(|((a, b), open)| a == b || *open));
    }
}

#[test]
fn every_read_finds_what_it_did() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let before = RED.load(Relaxed);
    let (mut joined, mut why) = (0, [0; PN_RG_TF_WHYS]);
    for seed in 1..=3000 {
        let mut m = Model::new(400, seed * 0x9e37_79b9, true);
        m.run(60);
        assert_eq!((m.wrong, m.q.broken), (0, 0), "seed {seed}");
        joined += m.joined;
        for (sum, n) in why.iter_mut().zip(m.q.why) {
            *sum += n;
        }
    }
    assert_eq!(RED.load(Relaxed), before);
    assert!(joined > 3000, "{joined} captures joined a pass");
    let [draw, update, overlap, ..] = why;
    assert!(draw > 500 && update > 100 && overlap > 1000, "{why:?}");
}

#[test]
fn a_question_left_out_is_a_red_line() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let before = RED.load(Relaxed);
    let (mut wrong, mut unseen) = (0, 0);
    for seed in 1..=300 {
        let mut m = Model::new(400, seed * 0x9e37_79b9, false);
        m.run(60);
        wrong += u32::from(m.wrong != 0);
        // (a capture into a waiting range spoils memory without a read: only the rule keeps that out)
        unseen += u32::from(m.wrong != 0 && m.q.broken == 0);
    }
    let red = RED.load(Relaxed) - before;
    assert!(
        wrong > 100 && red > 100,
        "{wrong} runs wrong, {red} red lines"
    );
    assert!(unseen < wrong / 4, "{unseen} of {wrong} runs not seen");
}

#[test]
fn a_full_queue_ends_the_pass() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = Model::new(1 << 16, 1, true);
    let (mut fullest, mut runs) = (0, 0);
    for i in 0..3000 {
        for (b, buffer) in m.state.tf.iter_mut().enumerate() {
            *buffer = [b as u64, BASE + 0x100 + (i * 4 + b as u64) * 16, 16];
        }
        m.state(BEGIN, 0);
        let far = (BASE + 0x3_0000, 16);
        m.capture([4; 4], 4, [far; 4]);
        m.state(1, BASE);
        fullest = fullest.max(m.q.n);
        runs = runs.max(m.q.runs);
    }
    m.draw((BASE, 0x3_0000));
    assert_eq!((m.wrong, m.q.broken), (0, 0));
    assert!(fullest as usize > PN_RG_TF_COPIES - 8, "{fullest}");
    assert!(runs >= 5, "{runs} runs of 12000 copies");
    m.flush();
    assert_eq!(m.now, m.late);
}
