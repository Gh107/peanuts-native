// SPDX-License-Identifier: GPL-3.0-only
// The report is based on igawa6's C implementation in engine/gfx/vk_android/vka_gprof.c.
//! `DM_VK_GPUPROF`: a profiled frame's GPU time by step, from its timestamps ([`super::gpu_marks`] writes and reads them).
//!
//! A step is what was recorded between two timestamps. The time up to a submission's or a part's start is left out: the
//! GPU waited for the recording there.
//!
//! With `DM_VK_GPUPROF_SPLIT` a render pass is ended after every few draws and opened again, so each step pays for the
//! pass's load and store. The cheapest step of each pass shape is taken as that price (the floor), and a shader pair's time
//! is what its steps took above it.

use super::cfmt::cut;
use super::replay::{PN_VKB_GP_KEYS, PnVkbGpKey, PnVkbGpStep};
use std::ffi::{CStr, CString, c_char, c_int};
use std::slice;

/// The bytes of a pass's description, the NUL among them.
pub const PN_VKB_GP_DESC: usize = 96;

/// [`PnVkbGpMark::kind`]: a full barrier.
pub const PN_VKB_GP_BARRIER: c_int = 0;
/// [`PnVkbGpMark::kind`]: a submission's start.
pub const PN_VKB_GP_SUBMISSION: c_int = 1;
/// [`PnVkbGpMark::kind`]: the start of a part of a submission.
pub const PN_VKB_GP_PART: c_int = 2;
/// [`PnVkbGpMark::kind`]: the end of a submission.
pub const PN_VKB_GP_COMMIT: c_int = 3;

/// A timestamp of the profiled frame: where it was recorded, what had been recorded in all by then, and the step it ends.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbGpMark {
    pub file: *const c_char,
    pub line: c_int,
    pub kind: c_int,
    pub draws: u64,
    pub passes: u64,
    pub ops: u64,
    /// The pass opened in the step; empty without one.
    pub desc: [c_char; PN_VKB_GP_DESC],
    pub w: PnVkbGpStep,
}

/// What a report is asked for beside its timestamps.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnVkbGpFrame {
    pub frame: u64,
    /// A timestamp's unit in ns.
    pub tick_ns: f64,
    /// `DM_VK_GPUPROF_SPLIT`, 0 when it is off.
    pub split: c_int,
    /// `DM_VK_GPUPROF_LIST`: every step in order as well.
    pub list: bool,
}

/// How many steps, shaders, barrier sites, pass shapes and shader pairs a report tells apart or names.
const TOP_STEPS: usize = 16;
const SHADERS: usize = 48;
const TOP_SHADERS: usize = 16;
const SITES: usize = 64;
const SHAPES: usize = 128;
const PAIRS: usize = 1024;
const TOP_PAIRS: usize = 40;
const TOP_PIXEL_SHADERS: usize = 24;

/// The bytes of a line's list, and of a step's shaders.
const LIST: usize = 1400;
const SITE_LIST: usize = 1200;
const STEP_TEXT: usize = 200;

impl PnVkbGpStep {
    /// Counts a draw or dispatch of `work` vertices or workgroups. A step names its first [`PN_VKB_GP_KEYS`] shader pairs.
    pub(super) fn note(&mut self, k: u8, key: u64, pkey: u64, work: u64) {
        match k {
            b'm' => self.nm += 1,
            b'c' => self.nc += 1,
            _ => self.nv += 1,
        }
        let k = k as c_char;
        let used = (self.nk as usize).min(PN_VKB_GP_KEYS);
        let known = self.key[..used]
            .iter()
            .position(|g| (g.k, g.key, g.pkey) == (k, key, pkey));
        let i = known.unwrap_or(used);
        let Some(g) = self.key.get_mut(i) else {
            return;
        };
        if known.is_none() {
            *g = PnVkbGpKey {
                k,
                key,
                pkey,
                n: 0,
                work: 0,
            };
            self.nk += 1;
        }
        g.n += 1;
        g.work = g.work.wrapping_add(work);
    }

    fn keys(&self) -> &[PnVkbGpKey] {
        &self.key[..(self.nk as usize).min(PN_VKB_GP_KEYS)]
    }

    fn cut_text(&self) -> String {
        let mut text = self.text();
        cut(&mut text, STEP_TEXT);
        text
    }
}

/// A mark with its texts read.
struct Mark<'a> {
    file: String,
    desc: String,
    m: &'a PnVkbGpMark,
}

/// A step: the marks around it, and its time.
#[derive(Clone, Copy)]
struct Step<'a> {
    /// The number of the mark that ends it.
    i: usize,
    from: &'a Mark<'a>,
    to: &'a Mark<'a>,
    ms: f64,
}

impl Step<'_> {
    fn draws(&self) -> u64 {
        self.to.m.draws.wrapping_sub(self.from.m.draws)
    }
    fn passes(&self) -> u64 {
        self.to.m.passes.wrapping_sub(self.from.m.passes)
    }
    fn ops(&self) -> u64 {
        self.to.m.ops.wrapping_sub(self.from.m.ops)
    }
    /// The pass opened in it and its shaders, as a line ends.
    fn what(&self) -> String {
        let pass = if self.to.desc.is_empty() {
            ""
        } else {
            "; pass "
        };
        format!("{pass}{}{}", self.to.desc, self.to.m.w.cut_text())
    }
}

/// A count and a time that belong to `of`.
struct Sum<T> {
    of: T,
    n: u32,
    ms: f64,
    work: u64,
    /// The time above the floors.
    over: f64,
}

/// The sum that belongs to `of`; `None` when there are `most` others.
fn sum_of<T: PartialEq>(sums: &mut Vec<Sum<T>>, of: T, most: usize) -> Option<&mut Sum<T>> {
    let i = match sums.iter().position(|s| s.of == of) {
        Some(i) => i,
        None if sums.len() == most => return None,
        None => {
            sums.push(Sum {
                of,
                n: 0,
                ms: 0.0,
                work: 0,
                over: 0.0,
            });
            sums.len() - 1
        }
    };
    sums.get_mut(i)
}

fn list(items: impl Iterator<Item = String>, size: usize) -> String {
    let mut line: String = items.collect();
    cut(&mut line, size);
    line
}

/// The steps between the marks, in the order the GPU ran them.
fn steps<'a>(marks: &'a [Mark<'a>], times: &[u64], tick_ns: f64) -> Vec<Step<'a>> {
    marks
        .windows(2)
        .zip(times.windows(2))
        .enumerate()
        .filter(|(_, (m, _))| !matches!(m[1].m.kind, PN_VKB_GP_SUBMISSION | PN_VKB_GP_PART))
        .map(|(i, (m, t))| Step {
            i: i + 1,
            from: &m[0],
            to: &m[1],
            ms: t[1].saturating_sub(t[0]) as f64 * tick_ns / 1e6,
        })
        .collect()
}

/// The frame's time by kind of step.
fn total_line(f: &PnVkbGpFrame, marks: usize, steps: &[Step]) -> String {
    let (mut all, mut pass, mut dispatch, mut copy, mut bare) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut passes, mut dispatches) = (0, 0);
    for s in steps {
        all += s.ms;
        // a dispatch counts neither as a draw nor as an op: its step is told by what it recorded, or it would be taken for
        // a bare barrier
        if s.to.m.passes > s.from.m.passes {
            pass += s.ms;
            passes += 1;
        } else if s.to.m.w.nc != 0 {
            dispatch += s.ms;
            dispatches += 1;
        } else if s.to.m.ops > s.from.m.ops || s.to.m.draws > s.from.m.draws {
            copy += s.ms;
        } else {
            bare += s.ms;
        }
    }
    format!(
        "gpu prof: frame {}: {marks} timestamps, {all:.2} ms GPU: passes {pass:.2} ms ({passes}), dispatches {dispatch:.2} ms \
         ({dispatches}), clears / copies {copy:.2} ms, steps with nothing recorded (barriers, uploads, writebacks) {bare:.2} ms",
        f.frame
    )
}

/// The dispatch steps by compute shader, and the draw steps with and without mesh draws.
fn shader_line(steps: &[Step]) -> String {
    let (mut mesh, mut vertex, mut single) = ((0.0, 0), (0.0, 0), 0.0);
    let mut shaders: Vec<Sum<u64>> = Vec::new();
    for s in steps {
        let w = &s.to.m.w;
        if w.nm != 0 {
            mesh = (mesh.0 + s.ms, mesh.1 + 1);
        } else if w.nv != 0 {
            vertex = (vertex.0 + s.ms, vertex.1 + 1);
        }
        if (w.nc, w.nv, w.nm) == (1, 0, 0) {
            single += s.ms;
            if let Some(c) = sum_of(&mut shaders, w.key[0].key, SHADERS) {
                c.n += 1;
                c.ms += s.ms;
                c.work = c.work.wrapping_add(w.key[0].work);
            }
        }
    }
    // swaps, not a sort: shaders of the same time keep the order the logs always had
    for a in 0..shaders.len() {
        for b in a + 1..shaders.len() {
            if shaders[b].ms > shaders[a].ms {
                shaders.swap(a, b);
            }
        }
    }
    let named = shaders
        .iter()
        .take(TOP_SHADERS)
        .map(|c| format!(" {:016x} {}x {:.2}ms ({} wg);", c.of, c.n, c.ms, c.work));
    format!(
        "gpu prof: steps with mesh draws {:.2} ms ({}), vertex draws only {:.2} ms ({}), single dispatches {single:.2} ms; by \
         compute shader:{}",
        mesh.0,
        mesh.1,
        vertex.0,
        vertex.1,
        list(named, LIST)
    )
}

/// The steps by the place in the source that recorded the barrier at their end.
fn site_line(steps: &[Step]) -> String {
    let mut sites: Vec<Sum<(&str, c_int)>> = Vec::new();
    for s in steps {
        if let Some(site) = sum_of(&mut sites, (&s.to.file, s.to.m.line), SITES) {
            site.n += 1;
            site.ms += s.ms;
        }
    }
    let named = sites
        .iter()
        .map(|s| format!(" {}:{} {}x {:.2}ms;", s.of.0, s.of.1, s.n, s.ms));
    format!("gpu prof: by site:{}", list(named, SITE_LIST))
}

/// The draw steps of a split frame that look alike: the passes of one description.
struct Shape<'a> {
    desc: &'a str,
    steps: u32,
    draws: u32,
    ms: f64,
    floor: f64,
}

/// `DM_VK_GPUPROF_SPLIT`: the draw steps' time by shader pair, above the floor of their pass shape. `steps` in GPU order.
fn split_lines(f: &PnVkbGpFrame, steps: &[Step], log: &mut dyn FnMut(String)) {
    let mut shapes: Vec<Shape> = Vec::new();
    // each draw step and its shape. A pass that was split opens again with the same description
    let mut drawn: Vec<(&Step, usize)> = Vec::new();
    let mut desc = "";
    for s in steps {
        if !s.to.desc.is_empty() {
            desc = &s.to.desc;
        }
        let draws = s.to.m.w.nv.wrapping_add(s.to.m.w.nm);
        if draws == 0 || desc.is_empty() {
            continue;
        }
        let i = match shapes.iter().position(|p| p.desc == desc) {
            Some(i) => i,
            None if shapes.len() == SHAPES => continue,
            None => {
                shapes.push(Shape {
                    desc,
                    steps: 0,
                    draws: 0,
                    ms: 0.0,
                    floor: 1e9,
                });
                shapes.len() - 1
            }
        };
        let p = &mut shapes[i];
        p.steps += 1;
        p.draws = p.draws.wrapping_add(draws);
        p.ms += s.ms;
        p.floor = p.floor.min(s.ms);
        drawn.push((s, i));
    }

    let mut pairs: Vec<Sum<(c_char, u64, u64)>> = Vec::new();
    let (mut all, mut over) = (0.0, 0.0);
    for (s, shape) in drawn {
        let keys = s.to.m.w.keys();
        let named: u32 = keys.iter().map(|g| g.n).sum();
        if named == 0 {
            continue;
        }
        let above = (s.ms - shapes[shape].floor).max(0.0);
        all += s.ms;
        over += above;
        // a step of several pairs: its time shared by their draws
        for g in keys {
            let share = f64::from(g.n) / f64::from(named);
            if let Some(p) = sum_of(&mut pairs, (g.k, g.key, g.pkey), PAIRS) {
                p.n = p.n.wrapping_add(g.n);
                p.work = p.work.wrapping_add(g.work);
                p.ms += s.ms * share;
                p.over += above * share;
            }
        }
    }

    log(format!(
        "gpu prof split: frame {}, {} draws a step at most: draw steps {all:.2} ms, {over:.2} ms above the floors; {} pass \
         shapes:",
        f.frame,
        f.split,
        shapes.len()
    ));
    for p in &shapes {
        log(format!(
            "gpu prof split:  shape {}: {} steps, {} draws, {:.2} ms, floor {:.3} ms a step, {:.2} ms above it",
            p.desc,
            p.steps,
            p.draws,
            p.ms,
            p.floor,
            p.ms - p.floor * f64::from(p.steps)
        ));
    }
    pairs.sort_by(|a, b| b.over.total_cmp(&a.over));
    for p in pairs.iter().take(TOP_PAIRS) {
        let (k, key, pkey) = p.of;
        let k = char::from(k as u8);
        let what = if k == 'v' { "vertices" } else { "workgroups" };
        let share = if over > 0.0 {
            100.0 * p.over / over
        } else {
            0.0
        };
        log(format!(
            "gpu prof split:  {k} {key:016x}/{pkey:016x} x{} ({} {what}): {:.3} ms, {:.3} above the floor ({share:.1} %)",
            p.n, p.work, p.ms, p.over
        ));
    }

    let mut pixel: Vec<Sum<u64>> = Vec::new();
    for p in &pairs {
        if let Some(x) = sum_of(&mut pixel, p.of.2, PAIRS) {
            x.n = x.n.wrapping_add(p.n);
            x.ms += p.ms;
            x.over += p.over;
        }
    }
    pixel.sort_by(|a, b| b.over.total_cmp(&a.over));
    let named = pixel
        .iter()
        .take(TOP_PIXEL_SHADERS)
        .map(|p| format!(" {:016x} x{} {:.2}/{:.2}ms;", p.of, p.n, p.over, p.ms));
    log(format!(
        "gpu prof split: by pixel shader (above the floor / all):{}",
        list(named, LIST)
    ));
}

/// The lines of a profiled frame.
fn report(f: &PnVkbGpFrame, marks: &[Mark], times: &[u64], log: &mut dyn FnMut(String)) {
    let mut steps = steps(marks, times, f.tick_ns);
    log(total_line(f, marks.len(), &steps));
    if f.list {
        for s in &steps {
            log(format!(
                "gpu prof: step #{} {:.3} ms: {}:{}, {} draws, {} ops{}",
                s.i,
                s.ms,
                s.to.file,
                s.to.m.line,
                s.draws(),
                s.ops(),
                s.what()
            ));
        }
    }
    if f.split != 0 {
        split_lines(f, &steps, log);
    }
    steps.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    for s in steps.iter().take(TOP_STEPS) {
        log(format!(
            "gpu prof:  #{} {:.3} ms: {}:{}, {} draws, {} passes, {} ops{}",
            s.i,
            s.ms,
            s.to.file,
            s.to.m.line,
            s.draws(),
            s.passes(),
            s.ops(),
            s.what()
        ));
    }
    log(shader_line(&steps));
    log(site_line(&steps));
}

/// A draw (`k` 'v', or 'm' for a mesh draw) or dispatch ('c') recorded in the open step.
///
/// # Safety
///
/// `s` is null or valid, and no other thread uses it meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_note(
    s: *mut PnVkbGpStep,
    k: c_char,
    key: u64,
    pkey: u64,
    work: u64,
) {
    // SAFETY: as documented.
    if let Some(s) = unsafe { s.as_mut() } {
        s.note(k as u8, key, pkey, work);
    }
}

/// Logs a profiled frame: its `n` marks and what the GPU wrote at each.
///
/// # Safety
///
/// `f` is null or valid, `marks` and `times` null or `n` elements. Each mark's `file` is null or a string, its `desc` ends
/// at a NUL. `log` takes a line and does not keep it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gp_report(
    f: *const PnVkbGpFrame,
    marks: *const PnVkbGpMark,
    times: *const u64,
    n: usize,
    log: Option<unsafe extern "C" fn(line: *const c_char)>,
) {
    // SAFETY: as documented.
    let (Some(f), Some(log), false) = (
        unsafe { f.as_ref() },
        log,
        marks.is_null() || times.is_null(),
    ) else {
        return;
    };
    // SAFETY: as documented.
    let (marks, times) = unsafe {
        (
            slice::from_raw_parts(marks, n),
            slice::from_raw_parts(times, n),
        )
    };
    let marks: Vec<Mark> = marks
        .iter()
        .map(|m| {
            let desc: Vec<u8> = m
                .desc
                .iter()
                .map(|c| *c as u8)
                .take_while(|c| *c != 0)
                .collect();
            let file = if m.file.is_null() {
                c""
            } else {
                // SAFETY: as documented.
                unsafe { CStr::from_ptr(m.file) }
            };
            Mark {
                file: file.to_string_lossy().into_owned(),
                desc: String::from_utf8_lossy(&desc).into_owned(),
                m,
            }
        })
        .collect();
    report(f, &marks, times, &mut |line| {
        let line = CString::new(line).unwrap_or_default();
        // SAFETY: a string that outlives the call.
        unsafe { log(line.as_ptr()) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: PnVkbGpFrame = PnVkbGpFrame {
        frame: 7,
        tick_ns: 1e6,
        split: 0,
        list: false,
    };

    /// A mark at `line` with the draws, passes and ops recorded by then.
    fn mark(line: c_int, kind: c_int, counts: [u64; 3], desc: &str) -> PnVkbGpMark {
        let mut d = [0; PN_VKB_GP_DESC];
        for (to, from) in d.iter_mut().zip(desc.bytes()) {
            *to = from as c_char;
        }
        PnVkbGpMark {
            file: c"vka_draw.c".as_ptr(),
            line,
            kind,
            draws: counts[0],
            passes: counts[1],
            ops: counts[2],
            desc: d,
            w: PnVkbGpStep::default(),
        }
    }

    fn lines(f: &PnVkbGpFrame, marks: &[PnVkbGpMark], times: &[u64]) -> Vec<String> {
        thread_local!(static LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) });
        unsafe extern "C" fn log(line: *const c_char) {
            // SAFETY: a line of the report.
            let line = unsafe { CStr::from_ptr(line) }.to_str().unwrap().to_owned();
            LINES.with_borrow_mut(|l| l.push(line));
        }
        assert_eq!(marks.len(), times.len());
        // SAFETY: lists of the length given.
        unsafe { pn_vkb_gp_report(f, marks.as_ptr(), times.as_ptr(), marks.len(), Some(log)) };
        LINES.take()
    }

    #[test]
    fn a_frame_is_told_by_kind_step_shader_and_site() {
        let mut marks = [
            mark(0, PN_VKB_GP_SUBMISSION, [0, 0, 0], ""),
            mark(10, PN_VKB_GP_BARRIER, [3, 1, 0], "640x360 c1"),
            mark(20, PN_VKB_GP_BARRIER, [3, 1, 0], ""),
            mark(30, PN_VKB_GP_BARRIER, [3, 1, 2], ""),
            mark(0, PN_VKB_GP_PART, [3, 1, 2], ""),
            mark(20, PN_VKB_GP_BARRIER, [3, 1, 2], ""),
        ];
        for _ in 0..3 {
            marks[1].w.note(b'v', 1, 2, 30);
        }
        marks[2].w.note(b'c', 5, 0, 64);
        // the part starts 100 ms after the step before it: the GPU waited
        let l = lines(&FRAME, &marks, &[0, 4, 6, 7, 107, 108]);
        assert_eq!(
            l[0],
            "gpu prof: frame 7: 6 timestamps, 8.00 ms GPU: passes 4.00 ms (1), dispatches 2.00 ms (1), clears / copies 1.00 ms, \
             steps with nothing recorded (barriers, uploads, writebacks) 1.00 ms"
        );
        assert_eq!(
            l[1],
            "gpu prof:  #1 4.000 ms: vka_draw.c:10, 3 draws, 1 passes, 0 ops; pass 640x360 c1; 3v 0m 0c v \
             0000000000000001/0000000000000002 x3 (90 vertices)"
        );
        assert!(l[2].starts_with(
            "gpu prof:  #2 2.000 ms: vka_draw.c:20, 0 draws, 0 passes, 0 ops; 0v 0m 1c c "
        ));
        assert_eq!(
            l[5],
            "gpu prof: steps with mesh draws 0.00 ms (0), vertex draws only 4.00 ms (1), single dispatches 2.00 ms; by compute \
             shader: 0000000000000005 1x 2.00ms (64 wg);"
        );
        assert_eq!(
            l[6],
            "gpu prof: by site: vka_draw.c:10 1x 4.00ms; vka_draw.c:20 2x 3.00ms; vka_draw.c:30 1x 1.00ms;"
        );
        assert_eq!(l.len(), 7);
        let listed = lines(
            &PnVkbGpFrame {
                list: true,
                ..FRAME
            },
            &marks,
            &[0, 4, 6, 7, 107, 108],
        );
        assert_eq!(listed.len(), 7 + 4);
        assert_eq!(
            listed[4],
            "gpu prof: step #5 1.000 ms: vka_draw.c:20, 0 draws, 0 ops; 0v 0m 0c"
        );
    }

    #[test]
    fn a_split_frame_is_told_above_each_shapes_floor() {
        let mut marks = vec![mark(0, PN_VKB_GP_SUBMISSION, [0, 0, 0], "")];
        // three steps of one pass, 2 ms its floor; the second has two pairs, and no description of its own
        for (i, desc) in ["shadow", "", "shadow"].into_iter().enumerate() {
            let n = i as u64 + 1;
            marks.push(mark(10, PN_VKB_GP_BARRIER, [n, n, 0], desc));
        }
        marks[1].w.note(b'v', 1, 9, 3);
        marks[2].w.note(b'v', 1, 9, 3);
        marks[2].w.note(b'm', 2, 8, 4);
        marks[3].w.note(b'v', 1, 9, 3);
        let l = lines(&PnVkbGpFrame { split: 1, ..FRAME }, &marks, &[0, 2, 8, 12]);
        assert_eq!(
            l[1..6],
            [
                "gpu prof split: frame 7, 1 draws a step at most: draw steps 12.00 ms, 6.00 ms above the floors; 1 pass shapes:",
                "gpu prof split:  shape shadow: 3 steps, 4 draws, 12.00 ms, floor 2.000 ms a step, 6.00 ms above it",
                "gpu prof split:  v 0000000000000001/0000000000000009 x3 (9 vertices): 9.000 ms, 4.000 above the floor (66.7 %)",
                "gpu prof split:  m 0000000000000002/0000000000000008 x1 (4 workgroups): 3.000 ms, 2.000 above the floor (33.3 %)",
                "gpu prof split: by pixel shader (above the floor / all): 0000000000000009 x3 4.00/9.00ms; 0000000000000008 x1 \
                 2.00/3.00ms;",
            ]
        );
    }

    #[test]
    fn a_step_names_no_more_pairs_than_it_has_room_for() {
        let mut w = PnVkbGpStep::default();
        for key in 0..6 {
            w.note(b'v', key, 0, 1);
        }
        w.note(b'v', 1, 0, 5);
        assert_eq!((w.nv, w.nk, w.key[1].n, w.key[1].work), (7, 4, 2, 6));
    }

    #[test]
    fn nothing_to_report_is_no_crash() {
        let l = lines(&PnVkbGpFrame { split: 2, ..FRAME }, &[], &[]);
        assert_eq!(l.len(), 5);
        assert!(l[0].starts_with("gpu prof: frame 7: 0 timestamps, 0.00 ms GPU"));
        // SAFETY: null is allowed.
        unsafe {
            pn_vkb_gp_note(std::ptr::null_mut(), 0, 0, 0, 0);
            pn_vkb_gp_report(&FRAME, std::ptr::null(), std::ptr::null(), 3, None);
        }
    }
}
