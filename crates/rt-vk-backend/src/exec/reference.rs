// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The submissions of `tests/c_exec/inputs.c` once more, on the same GPU of its own making: the same Vulkan calls, stores
//! into the game's memory and log lines in the same order as the C made (`tests/c_exec/sums.txt`).

use super::queries::Proofs;
use super::vk::{Handle, QueryPoolInfo, RESULT_AVAILABILITY};
use super::*;
use crate::effects;
use rt_config::pn_engine_config_default;
use std::cell::RefCell;
use std::ffi::CStr;

struct Random(u64);

impl Random {
    fn next(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as u32 % n
    }
}

/// The address of the game's first word (0 is no address).
const MEMORY: u64 = 1000;

/// What differs between the runs.
#[derive(Clone, Copy)]
struct Kind {
    sync_log: bool,
    zero: bool,
    fails: u32,
    ts: Option<&'static CStr>,
}

struct World {
    sum: u64,
    kind: Kind,
    clock: u64,
    guest: u64,
    memory: [u64; 64],
    /// Query pools: each query's value and whether it is there.
    pools: Vec<Vec<(u64, bool)>>,
    made: u32,
    error: bool,
    gpu: u64,
    random: Random,
    generation: u32,
    config: *mut PnEngineConfig,
    controls: *mut PnLiveControls,
    /// The pools are shadowed.
    shadow: bool,
}

thread_local! {
    static WORLD: RefCell<Option<World>> = const { RefCell::new(None) };
}

fn world<T>(f: impl FnOnce(&mut World) -> T) -> T {
    WORLD.with(|w| f(w.borrow_mut().as_mut().unwrap()))
}

impl World {
    fn hash(&mut self, v: u64) {
        self.sum = (self.sum ^ v).wrapping_mul(0x100_0000_01b3);
        self.sum ^= self.sum >> 29;
    }

    fn all(&mut self, values: &[u64]) {
        values.iter().for_each(|v| self.hash(*v));
    }

    fn line(&mut self, before: &str, line: *const c_char) {
        // SAFETY: a log line.
        let line = unsafe { CStr::from_ptr(line) }.to_bytes();
        self.hash(0x11);
        before.bytes().for_each(|b| self.hash(b.into()));
        line.iter().for_each(|b| self.hash((*b).into()));
    }

    fn pool(&mut self, pool: u64) -> &mut Vec<(u64, bool)> {
        &mut self.pools[pool as usize - 0x100]
    }

    fn reset(&mut self, what: u64, cmd: Handle, pool: u64, first: u32, n: u32) {
        self.all(&[what, cmd as u64, pool, first.into(), n.into()]);
        self.pool(pool)[first as usize..(first + n) as usize].fill((0, false));
    }
}

unsafe extern "C" fn create(
    _: Handle,
    i: *const QueryPoolInfo,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    // SAFETY: the pool's description and its place.
    let (i, out) = unsafe { (&*i, &mut *out) };
    world(|w| {
        w.all(&[1, i.stype as u64, i.kind as u64, i.count.into()]);
        let fails = w.kind.fails >> w.made & 1 != 0;
        w.made += 1;
        w.pools.push(vec![(0, false); 17000]);
        if fails {
            return -1;
        }
        *out = 0xff + u64::from(w.made);
        0
    })
}

unsafe extern "C" fn reset(_: Handle, pool: u64, first: u32, n: u32) {
    world(|w| w.reset(2, std::ptr::null_mut(), pool, first, n));
}

unsafe extern "C" fn cmd_reset(cmd: Handle, pool: u64, first: u32, n: u32) {
    world(|w| w.reset(3, cmd, pool, first, n));
}

unsafe extern "C" fn cmd_time(cmd: Handle, stage: u32, pool: u64, q: u32) {
    world(|w| {
        w.all(&[4, cmd as u64, stage.into(), pool, q.into()]);
        w.gpu += if w.random.next(2000) != 0 {
            w.random.next(90000).into()
        } else {
            6_000_000
        };
        let there = w.random.next(40) != 0;
        let time = w.gpu;
        w.pool(pool)[q as usize] = (time, there);
    });
}

unsafe extern "C" fn begin_query(cmd: Handle, pool: u64, q: u32, flags: u32) {
    world(|w| w.all(&[5, cmd as u64, pool, q.into(), flags.into()]));
}

unsafe extern "C" fn end_query(cmd: Handle, pool: u64, q: u32) {
    world(|w| {
        w.all(&[6, cmd as u64, pool, q.into()]);
        let samples = if w.random.next(3) != 0 {
            w.random.next(5000)
        } else {
            0
        };
        let there = w.random.next(9) != 0;
        w.pool(pool)[q as usize] = (samples.into(), there);
    });
}

unsafe extern "C" fn results(
    _: Handle,
    pool: u64,
    first: u32,
    n: u32,
    size: usize,
    out: *mut u64,
    stride: u64,
    flags: u32,
) -> i32 {
    world(|w| {
        let enough = size as u64 >= u64::from(n) * stride - 8;
        w.all(&[
            7,
            pool,
            first.into(),
            n.into(),
            enough.into(),
            stride,
            flags.into(),
        ]);
        if w.error {
            return -4;
        }
        let mut r = 0;
        for i in 0..n as usize {
            let (value, there) = w.pool(pool)[first as usize + i];
            // SAFETY: `out` has room for `n` results `stride` bytes apart.
            unsafe {
                let o = out.byte_add(i * stride as usize);
                if there {
                    *o = value;
                } else {
                    r = 1;
                }
                if flags & RESULT_AVAILABILITY != 0 {
                    *o.add(1) = there.into();
                }
            }
        }
        r
    })
}

unsafe extern "C" fn proc_addr(_: Handle, name: *const c_char) -> PnVkbFn {
    // SAFETY: a function's name.
    let f: *const () = match unsafe { CStr::from_ptr(name) }.to_bytes() {
        b"vkCreateQueryPool" => create as *const (),
        b"vkResetQueryPool" => reset as *const (),
        b"vkGetQueryPoolResults" => results as *const (),
        b"vkCmdResetQueryPool" => cmd_reset as *const (),
        b"vkCmdWriteTimestamp" => cmd_time as *const (),
        _ => return None,
    };
    // SAFETY: a function, called with the type its name has.
    Some(unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn()>(f) })
}

unsafe extern "C" fn store(addr: u64, bytes: *const c_void, len: usize) {
    // SAFETY: a report's words.
    let words = unsafe { std::slice::from_raw_parts(bytes.cast::<u64>(), len / 8) };
    let addr = addr - MEMORY;
    world(|w| {
        w.all(&[8, addr, len as u64]);
        w.memory[addr as usize..][..words.len()].copy_from_slice(words);
    });
}

unsafe extern "C" fn event(e: *const PnVkbEffect) {
    // SAFETY: an effect.
    let e = unsafe { &*e };
    world(|w| {
        let at = e.addr - MEMORY;
        w.all(&[8, at, 4]);
        let word = &mut w.memory[at as usize];
        let v = if e.mode == 1 {
            (*word as u32).wrapping_add(e.v)
        } else {
            e.v
        };
        *word = *word >> 32 << 32 | u64::from(v);
    });
}

extern "C" fn cfg() -> *const PnEngineConfig {
    world(|w| w.config)
}
extern "C" fn live() -> *mut PnLiveControls {
    world(|w| w.controls)
}
unsafe extern "C" fn log(line: *const c_char) {
    world(|w| w.line("[vk] ", line));
}
unsafe extern "C" fn red(line: *const c_char) {
    world(|w| w.line("[RED] vk: ", line));
}
unsafe extern "C" fn red_repeat() -> c_int {
    1
}
extern "C" fn now() -> u64 {
    world(|w| w.clock)
}
extern "C" fn guest_now() -> u64 {
    world(|w| w.guest)
}
extern "C" fn zero_counters() -> bool {
    world(|w| w.kind.zero)
}
extern "C" fn report_times(_: *mut u32) -> *const c_char {
    world(|w| w.kind.ts.map_or(std::ptr::null(), CStr::as_ptr))
}
extern "C" fn sync_log() -> bool {
    world(|w| w.kind.sync_log)
}
extern "C" fn floor_done(n: c_int) {
    world(|w| w.all(&[9, n as u64]));
}
extern "C" fn floor_span(frame: u64, ns: u64) {
    world(|w| w.all(&[10, frame, ns]));
}
extern "C" fn shadow_on() -> c_int {
    world(|w| w.shadow.into())
}
extern "C" fn shadow_done(fence: u64) {
    world(|w| w.all(&[12, fence]));
}

const REPLAY: PnVkbExecHost = PnVkbExecHost {
    cfg,
    live,
    log,
    red,
    red_repeat,
    now,
    guest_now,
    store,
    event,
    zero_counters,
    sync_log,
    report_times,
    floor_done,
    floor_span,
    shadow_on,
    shadow_done,
};

const NO_CODE: PnVkbSpirv = PnVkbSpirv {
    words: std::ptr::null(),
    bytes: 0,
};

const PROOFS: Proofs = Proofs {
    bind: |_, generation| {
        *generation = world(|w| {
            w.generation += 1;
            w.generation
        });
        *generation % 5 != 0
    },
    complete: |slot, generation, samples| {
        world(|w| w.all(&[13, slot.into(), generation.into(), samples]));
    },
};

/// The completion thread's side.
struct Queue {
    commits: Vec<(u64, Vec<PnVkbEffect>)>,
    done: u64,
}

impl Queue {
    fn complete(&mut self, x: &Exec, d: Option<&Device>, r: &mut Random, to: u64) {
        let n = self.commits.partition_point(|c| c.0 <= to);
        for (fence, mut effects) in self.commits.drain(..n) {
            let guest = r.next(3_000_000);
            let error = r.next(60) == 0;
            world(|w| {
                w.guest += u64::from(guest);
                w.error = error;
            });
            completion::run(x, &REPLAY, d, &mut effects);
            world(|w| w.error = false);
            self.done = fence;
        }
        self.done = self.done.max(to);
    }
}

/// The commits that wait for a signal are the process's, so one test at a time makes some.
static COMMITS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn alone() -> std::sync::MutexGuard<'static, ()> {
    COMMITS.lock().unwrap_or_else(|e| e.into_inner())
}

/// This thread's world for a run of kind `kind`, and its device.
fn begin(kind: u32) -> Option<Device> {
    let on = |n: u32| kind != n;
    let config = Box::leak(Box::new(pn_engine_config_default()));
    config.exec.occlusion = on(1);
    let controls: &PnLiveControls = Box::leak(Box::default());
    controls.oq_sysmem.store(kind % 3, Relaxed);
    let world_of = World {
        sum: 0xcbf2_9ce4_8422_2325,
        kind: Kind {
            sync_log: kind == 7,
            zero: kind >> 1 & 1 != 0,
            fails: match kind {
                5 => 1,
                6 => 2,
                9 => 4,
                _ => 0,
            },
            ts: match kind {
                10 => Some(c"submission"),
                11 => Some(c"segment"),
                _ => None,
            },
        },
        clock: 5_000_000,
        guest: 77_000_000,
        memory: [0; 64],
        pools: Vec::new(),
        made: 0,
        error: false,
        gpu: 1000,
        random: Random(88_172_645_463_325_252),
        generation: 0,
        config,
        controls: std::ptr::from_ref(controls).cast_mut(),
        shadow: false,
    };
    WORLD.with(|w| *w.borrow_mut() = Some(world_of));
    // SAFETY: functions with the types of their names.
    let (proc_addr, begin_query, end_query) = unsafe {
        type F = unsafe extern "C" fn();
        (
            Some(std::mem::transmute::<*const (), F>(proc_addr as *const ())),
            Some(std::mem::transmute::<*const (), F>(
                begin_query as *const (),
            )),
            Some(std::mem::transmute::<*const (), F>(end_query as *const ())),
        )
    };
    on(2).then(|| {
        let d = PnVkbExecDevice {
            device: 0x77 as *mut c_void,
            host_query_reset: on(3),
            precise: kind & 1 != 0,
            feedback_loops: on(7),
            system_memory: kind >> 2 & 1 != 0,
            tick_ns: if on(4) { 52.083_332_f32.into() } else { 0.0 },
            depth_clear: 1,
            triangle: NO_CODE,
            fills: [NO_CODE; 3],
            turn: NO_CODE,
            depth_copy: NO_CODE,
            depth_resolve: NO_CODE,
            push_descriptors: false,
            proc_addr,
            fns: PnVkbExecFns {
                begin_query,
                end_query,
                ..PnVkbExecFns::NONE
            },
        };
        // SAFETY: as above.
        unsafe { Device::new(&d) }
    })
}

fn run(kind: u32) -> Vec<String> {
    let made = begin(kind);
    let d = made.as_ref();
    let x = Box::leak(Box::new(Exec::with_slots(PROOFS, 8)));
    let (h, all) = (&REPLAY, kind == 8);
    let mut r = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(u64::from(kind) + 1));
    let mut q = Queue {
        commits: Vec::new(),
        done: 0,
    };
    let (mut slots, mut frame, mut sums) = ([0u64; 8], 1u64, Vec::new());
    let post = |e| x.completion.post(e);
    for round in 0..3000u64 {
        let (k, fence) = ((round % 8) as u32, round + 1);
        let time = r.next(4_000_000);
        world(|w| w.clock += u64::from(time));
        frame += u64::from(r.next(3) == 0);
        let cmd = if d.is_some() && r.next(50) != 0 {
            (0x1000 + k) as usize as Handle
        } else {
            std::ptr::null_mut()
        };
        if let Some(d) = d.filter(|_| !cmd.is_null()) {
            if slots[k as usize] > q.done {
                q.complete(x, Some(d), &mut r, slots[k as usize]);
            }
            x.times.keep(d, k);
            for i in (0..8).filter(|i| slots[*i as usize] <= q.done) {
                x.times.slot_done(h, d, i);
            }
        }
        let quiet = round % 300 < 20;
        if round % 300 == 0 {
            x.counter.stop_counting();
        }
        x.times.frame_begins(h, frame);
        if let Some(d) = d.filter(|_| !cmd.is_null()) {
            x.times.begin(h, d, cmd, k, frame);
        }
        let report = |kind: u32, at: u32| {
            let addr = MEMORY + u64::from(at);
            let own = matches!(kind, 0 | 16) && !cmd.is_null();
            let query = own.then(|| x.times.report_query()).flatten();
            if let (Some(q), Some(d)) = (query, d) {
                x.times.write_report(d, cmd, q, kind == 16);
            }
            let to = (addr, kind);
            if kind != 1 || !x.counter.report(h, d, cmd, to, post) {
                post(PnVkbEffect {
                    kind: 2,
                    v: query.map_or(0, |q| q + 1),
                    r#type: kind,
                    addr,
                    q0: query.map_or(0, |q| x.times.slot_use(q).into()),
                    ..PnVkbEffect::default()
                });
            }
        };
        let next_part = |d: &Device| {
            x.times.peek(h, d, k, all);
            let (part, queries) = x.times.next_part(k);
            if let Some((end, begin)) = queries {
                x.times.write_part(d, cmd, end, false);
                x.times.write_part(d, cmd, begin, true);
            }
            world(|w| w.hash(part.into()));
        };
        for _ in 0..r.next(if round % 100 == 99 { 600 } else { 40 }) {
            match r.next(13) {
                0..=2 => {
                    let skipped = r.next(9) == 0;
                    if cmd.is_null() {
                        x.counter.missed(1, false);
                    } else {
                        x.counter.draw(d, cmd);
                        x.counter.missed(skipped.into(), true);
                    }
                }
                3 => {
                    x.counter.close(d, cmd);
                    if r.next(50) == 0 && x.counter.system_memory() {
                        h.log("occlusion queries: the first pass announced as a feedback loop for its query (DM_VK_OQ_SYSMEM)".into());
                    }
                }
                4 => {
                    let at = 2 * r.next(30);
                    if !quiet {
                        report(1, at);
                    }
                }
                5 => {
                    if r.next(3) == 0 && !quiet {
                        x.counter.reset(h, d, cmd, post);
                    }
                }
                6 => {
                    let kind = if r.next(2) != 0 { 0 } else { 16 };
                    report(kind, 2 * r.next(30));
                }
                7 => {
                    let (mode, v) = (r.next(2), r.next(1000));
                    post(PnVkbEffect {
                        kind: 1,
                        mode,
                        v,
                        addr: MEMORY + 62,
                        ..PnVkbEffect::default()
                    });
                }
                8 => {
                    if let Some(d) = d.filter(|_| !cmd.is_null() && r.next(3) == 0) {
                        next_part(d);
                    }
                }
                9 => {
                    // The frozen C oracle (tests/c_exec/inputs.c) only proved while
                    // SAMPLES_PASSED counting was inactive; coexistence is tested in exec::queries.
                    if x.counter.on(h, d) && x.counter.can_prove_legacy(d) {
                        let slot = x.counter.prove(d, cmd);
                        world(|w| w.hash(slot as u64));
                        if slot >= 0 {
                            x.counter.proven(d, cmd, slot as u32, post);
                        }
                    }
                }
                10 => {
                    let v = r.next(2);
                    post(PnVkbEffect {
                        kind: 3,
                        v,
                        addr: frame,
                        ..PnVkbEffect::default()
                    });
                }
                11 => {
                    let f = frame.wrapping_sub(r.next(12).into());
                    let (busy, span) = x.times.frame_ms(f);
                    let begins = x.counter.begins(cmd);
                    world(|w| w.all(&[busy.to_bits(), span.to_bits(), begins.into()]));
                }
                _ => {
                    report(5, 2 * r.next(30));
                    post(PnVkbEffect {
                        kind: 4,
                        addr: round + 1,
                        ..PnVkbEffect::default()
                    });
                }
            }
        }
        let storm = (250..259).contains(&(round % 500));
        if storm {
            if let Some(d) = d.filter(|_| !cmd.is_null()) {
                for _ in 0..2500 {
                    x.counter.draw(Some(d), cmd);
                    x.counter.close(Some(d), cmd);
                }
            }
            (0..140).for_each(|i| report(0, 2 * (i % 30)));
            if let Some(d) = d.filter(|_| !cmd.is_null()) {
                (0..40).for_each(|_| next_part(d));
            }
        }
        x.counter.flush(d, cmd, post);
        let waits = !cmd.is_null() && r.next(6) == 0;
        let signal = if waits { 0 } else { fence };
        let (effects, others) = x.completion.commit(fence, signal);
        let mut effects = effects.unwrap();
        world(|w| w.hash(others.into()));
        if let Some(d) = d.filter(|_| !cmd.is_null()) {
            x.times.end(d, cmd, k);
            slots[k as usize] = fence;
            if signal != 0 && r.next(4) == 0 {
                effects.push(PnVkbEffect {
                    kind: 7,
                    addr: fence,
                    ..PnVkbEffect::default()
                });
            }
        }
        if cmd.is_null() {
            q.complete(x, d, &mut r, fence - 1);
            completion::run(x, h, d, &mut effects);
            q.done = fence;
        } else if signal != 0 {
            q.commits.push((signal, effects));
        }
        if r.next(3) == 0 && !q.commits.is_empty() && !storm {
            let to = q.commits[r.next(q.commits.len() as u32) as usize].0;
            q.complete(x, d, &mut r, to);
        }
        if r.next(200) == 0 {
            if let Some(d) = d {
                x.times.stall(h, d);
            }
            x.times.hang(h, k);
        }
        if round % 300 == 299 {
            let (counts, state, precise, flying) = x.counter.stats(d);
            let written = x.completion.written();
            sums.push(world(|w| {
                w.all(&counts);
                w.all(&[(state as u32).into(), precise.into(), flying, written]);
                let memory = w.memory;
                w.all(&memory);
                format!("run {kind} to {}: {:016x}", round + 1, w.sum)
            }));
        }
    }
    // what still waits for a signal is no other run's
    effects::carry(0, u64::MAX, Vec::new());
    sums
}

#[test]
fn submissions_are_counted_timed_and_completed_as_in_the_c() {
    let _alone = alone();
    let sums: Vec<String> = (0..12).flat_map(run).collect();
    let c: Vec<&str> = include_str!("../../tests/c_exec/sums.txt")
        .lines()
        .collect();
    assert_eq!(sums.len(), c.len());
    for (rust, c) in sums.iter().zip(c) {
        assert_eq!(rust, c);
    }
}

/// A game that begins queries every frame and reports rarely kept them all in flight until the ring was full. What a submission
/// closed goes back with it, and still counts.
#[test]
fn rare_reports_do_not_fill_the_ring() {
    let made = begin(1);
    world(|w| w.kind.ts = None);
    // SAFETY: this thread's own configuration.
    world(|w| unsafe { (*w.config).exec.occlusion = true });
    let (d, h, cmd) = (made.as_ref(), &REPLAY, 0x1000 as Handle);
    let x = Box::leak(Box::new(Exec::with_slots(PROOFS, 8)));
    let effects = std::cell::RefCell::new(Vec::new());
    let post = |e| effects.borrow_mut().push(e);
    let complete = || {
        for e in effects.take() {
            assert!(x.counter.done(h, d, &e, 7));
        }
    };
    x.counter.reset(h, d, cmd, post);
    let mut samples = 0;
    for _ in 0..16384 + 100 {
        x.counter.draw(d, cmd);
        x.counter.draw(d, cmd); // (inside the open query)
        x.counter.flush(d, cmd, post);
        samples += world(|w| {
            let last = w.pool(0x100).iter_mut().find(|q| **q != (0, false));
            last.map_or(1, |q| if q.1 { q.0 } else { 1 })
        });
        assert_eq!(effects.borrow().len(), 1);
        complete();
    }
    let (counts, state, _, flying) = x.counter.stats(d);
    assert_eq!((state, counts[3], counts[4], flying), (1, 16484, 0, 1));
    // a draw the replay skipped reaches the count at the flush, and a report without queries holds all of it
    x.counter.missed(3, true);
    x.counter.flush(d, cmd, post);
    assert!(x.counter.report(h, d, cmd, (MEMORY + 4, 1), post));
    complete();
    assert_eq!(world(|w| (w.memory[4], w.memory[5])), (samples + 3, 7));
}

#[test]
fn effects_go_from_the_commit_that_signals_to_their_run_once() {
    let _alone = alone();
    let _none = begin(2);
    // SAFETY: this module's callbacks, effects and lists, each used as its function says.
    unsafe {
        pn_vkb_exec_host(&REPLAY);
        let event = |v| PnVkbEffect {
            kind: 1,
            mode: 1,
            v,
            addr: MEMORY + 8,
            ..PnVkbEffect::default()
        };
        let commit = |fence, signal, more: Option<PnVkbEffect>| {
            let (mut others, mut n) = (false, -1);
            let list = completion::pn_vkb_effects_commit(fence, signal, &mut others);
            if let Some(e) = &more {
                completion::pn_vkb_effects_add(list, e);
            }
            let effects = completion::pn_vkb_effects_ship(list, &mut n);
            assert_eq!(effects.is_null(), n == 0);
            (effects, n, others)
        };
        completion::pn_vkb_effect_post(&event(9));
        completion::pn_vkb_effects_begin();
        completion::pn_vkb_effect_post(&event(1));
        let (none, n, others) = commit(1, 0, None);
        assert_eq!((none.is_null(), n, others), (true, 0, true), "it waits");
        completion::pn_vkb_effect_post(&event(10));
        let (effects, n, others) = commit(2, 2, Some(event(100)));
        assert_eq!((n, others), (3, true));
        completion::pn_vkb_effects_run(effects, n);
        assert_eq!(world(|w| w.memory[8]), 111);
        completion::pn_vkb_effect_post(&event(1000));
        let (effects, n, others) = commit(3, 3, None);
        assert_eq!((n, others), (1, false));
        completion::pn_vkb_effects_run(effects, n);
        assert_eq!(world(|w| w.memory[8]), 1111);
        // the shadow pool copies back up to the signal, before the event says that the data is there
        world(|w| w.shadow = true);
        completion::pn_vkb_effect_post(&event(1));
        let (effects, n, _) = commit(4, 6, None);
        let list = std::slice::from_raw_parts(effects.cast::<PnVkbEffect>(), n as usize);
        assert_eq!(
            list.iter().map(|e| (e.kind, e.addr)).collect::<Vec<_>>(),
            [(7, 6), (1, MEMORY + 8)]
        );
        completion::pn_vkb_effects_run(effects, n);
        completion::pn_vkb_effects_run(std::ptr::null_mut(), 0);
    }
}
