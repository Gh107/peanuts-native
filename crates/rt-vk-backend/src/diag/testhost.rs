// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A replay for the tests: guest memory, a log and the answers of the callbacks, one per test thread.

use super::PnVkbDiagHost;
use crate::tail::PnVkbCopy;
use rt_config::{PnEngineConfig, PnLiveControls, pn_engine_config_default};
use rt_rendergraph::{PnRgUbQueue, pn_rg_ub_defer, pn_rg_ub_overlaps};
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_void};

#[derive(Default)]
struct State {
    memory: Vec<(u64, Vec<u8>)>,
    log: Vec<String>,
    frame: u64,
    chunks: Vec<(u64, u64)>,
    buffer: u64,
    slots: Vec<u32>,
    texstats_lines: i32,
    texstats_seen: Vec<i32>,
    /// The first address of a virtual pool; 0 = there is none.
    virtual_from: u64,
    shadow: bool,
    /// Memory pools: start, size, flags.
    pools: Vec<(u64, u64, u32)>,
    done: u64,
    never: u32,
    /// Guest memory copied for a tail, and whether there is no more room for any.
    copies: Vec<(u64, u64)>,
    copied: u64,
    /// Where the copies are said to be; 0: nowhere.
    copy_into: u64,
    no_copies: bool,
    released: u64,
    /// The fences waited for.
    waits: Vec<u64>,
    updates: Option<Box<PnRgUbQueue>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static CONFIG: (*mut PnEngineConfig, *mut PnLiveControls) = (
        Box::leak(Box::new(pn_engine_config_default())),
        Box::leak(Box::default()),
    );
}

pub(crate) struct World;

impl World {
    pub fn new() -> Self {
        STATE.with(|s| *s.borrow_mut() = State::default());
        let w = World;
        w.cfg(|c| *c = pn_engine_config_default());
        // SAFETY: this thread's own controls; no reference to them is alive.
        CONFIG.with(|c| unsafe { *c.1 = PnLiveControls::default() });
        w
    }

    pub fn host(&self) -> PnVkbDiagHost {
        PnVkbDiagHost {
            cfg: Some(cfg),
            live: Some(live),
            frame: Some(frame),
            read: Some(read),
            read_plain: Some(read_plain),
            log: Some(log),
            red: None,
            red_repeat: None,
            chunks: Some(chunks),
            buffer_at: Some(buffer_at),
            watch_memory: Some(watch_memory),
            module_at: Some(module_at),
            texture_peek: Some(texture_peek),
            texture_desc: Some(texture_desc),
            sampler_peek: Some(sampler_peek),
            texture_image: Some(texture_image),
            texstats_room: Some(texstats_room),
            texstats_new: Some(texstats_new),
            texstats_desc_new: Some(texstats_desc_new),
            segment_word: Some(segment_word),
            sub_frame: Some(frame),
            shadow_on: Some(shadow_on),
            sparse_run: Some(sparse_run),
            pool_at: Some(pool_at),
            done: Some(done),
            tail_never: Some(tail_never),
            tail_copy: Some(tail_copy),
            released: Some(released),
            tail_wait: Some(tail_wait),
            updates: Some(updates),
        }
    }

    pub fn cfg(&self, f: impl FnOnce(&mut PnEngineConfig)) {
        // SAFETY: this thread's own configuration; the tests hold no reference across the call.
        CONFIG.with(|c| f(unsafe { &mut *c.0 }));
    }

    pub fn live(&self) -> &PnLiveControls {
        // SAFETY: leaked, so it lives on; the fields are atomics.
        CONFIG.with(|c| unsafe { &*c.1 })
    }

    pub fn write(&self, addr: u64, words: &[u32]) {
        let bytes = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.write_bytes(addr, bytes);
    }

    pub fn write_bytes(&self, addr: u64, bytes: Vec<u8>) {
        STATE.with(|s| {
            let mem = &mut s.borrow_mut().memory;
            mem.retain(|(a, _)| *a != addr);
            mem.push((addr, bytes));
        });
    }

    pub fn unmap(&self, addr: u64) {
        STATE.with(|s| s.borrow_mut().memory.retain(|(a, _)| *a != addr));
    }

    pub fn frame(&self, frame: u64) {
        STATE.with(|s| s.borrow_mut().frame = frame);
    }

    pub fn chunks(&self, chunks: &[(u64, u64)]) {
        STATE.with(|s| s.borrow_mut().chunks = chunks.to_vec());
    }

    pub fn buffer(&self, handle: u64) {
        STATE.with(|s| s.borrow_mut().buffer = handle);
    }

    /// The memory of every watch set (the tests use one at a time).
    pub fn slots(&self, words: Vec<u32>) {
        STATE.with(|s| s.borrow_mut().slots = words);
    }

    pub fn virtual_from(&self, addr: u64) {
        STATE.with(|s| s.borrow_mut().virtual_from = addr);
    }

    pub fn pools(&self, pools: &[(u64, u64, u32)]) {
        STATE.with(|s| s.borrow_mut().pools = pools.to_vec());
    }

    pub fn shadow(&self, on: bool) {
        STATE.with(|s| s.borrow_mut().shadow = on);
    }

    /// The last submission the GPU has done.
    pub fn done(&self, fence: u64) {
        STATE.with(|s| s.borrow_mut().done = fence);
    }

    /// The last submission whose tail runs on without the game.
    pub fn released(&self, fence: u64) {
        STATE.with(|s| s.borrow_mut().released = fence);
    }

    /// The fences waited for since the last call.
    pub fn waits(&self) -> Vec<u64> {
        STATE.with(|s| std::mem::take(&mut s.borrow_mut().waits))
    }

    /// Defers inline updates, after those that are waiting.
    pub fn updates(&self, all: &[(u64, &[u8])]) {
        STATE.with(|s| {
            let q = &mut s.borrow_mut().updates;
            // SAFETY: an empty queue is all zeros.
            let q = q.get_or_insert_with(|| unsafe { Box::new_zeroed().assume_init() });
            for (addr, bytes) in all {
                let mut changed = false;
                let len = bytes.len() as u64;
                // SAFETY: a queue of its own and the bytes given.
                assert!(unsafe {
                    pn_rg_ub_defer(&mut **q, *addr, len, bytes.as_ptr(), &mut changed)
                });
            }
        });
    }

    /// The copies that follow lie here.
    pub fn copy_into(&self, bytes: &mut [u8]) {
        STATE.with(|s| s.borrow_mut().copy_into = bytes.as_mut_ptr().addr() as u64);
    }

    /// Whether an update is waiting that touches a range.
    pub fn updated(&self, addr: u64, len: u64) -> bool {
        STATE.with(|s| {
            let s = s.borrow();
            // SAFETY: a queue of its own.
            s.updates
                .as_ref()
                .is_some_and(|q| unsafe { pn_rg_ub_overlaps(&**q, addr, len) })
        })
    }

    /// Takes the waiting updates out, as the replay does to have the GPU copy them.
    pub fn copy_updates(&self) {
        STATE.with(|s| s.borrow_mut().updates = None);
    }

    pub fn waiting_updates(&self) -> usize {
        STATE.with(|s| s.borrow().updates.as_ref().map_or(0, |q| q.n as usize))
    }

    pub fn never(&self, why: u32) {
        STATE.with(|s| s.borrow_mut().never = why);
    }

    pub fn no_copies(&self) {
        STATE.with(|s| s.borrow_mut().no_copies = true);
    }

    /// The ranges copied for a tail since the last call.
    pub fn copies(&self) -> Vec<(u64, u64)> {
        STATE.with(|s| std::mem::take(&mut s.borrow_mut().copies))
    }

    /// The lines logged since the last call.
    pub fn log(&self) -> Vec<String> {
        STATE.with(|s| std::mem::take(&mut s.borrow_mut().log))
    }
}

unsafe extern "C" fn cfg() -> *const PnEngineConfig {
    CONFIG.with(|c| c.0)
}

unsafe extern "C" fn live() -> *mut PnLiveControls {
    CONFIG.with(|c| c.1)
}

unsafe extern "C" fn frame() -> u64 {
    STATE.with(|s| s.borrow().frame)
}

unsafe extern "C" fn read_plain(addr: u64, len: u64, out: *mut c_void) -> c_int {
    // SAFETY: as `read`.
    unsafe { read(addr, out, len as usize) }
}

unsafe extern "C" fn read(addr: u64, out: *mut c_void, len: usize) -> c_int {
    STATE.with(|s| {
        for (base, bytes) in &s.borrow().memory {
            let Some(at) = addr.checked_sub(*base).map(|a| a as usize) else {
                continue;
            };
            if at + len <= bytes.len() {
                // SAFETY: the caller has `len` writable bytes at `out`.
                unsafe { out.copy_from(bytes[at..].as_ptr().cast(), len) };
                return 1;
            }
        }
        0
    })
}

unsafe extern "C" fn log(line: *const c_char) {
    // SAFETY: a NUL-terminated line.
    let line = unsafe { CStr::from_ptr(line) }.to_str().unwrap().to_owned();
    STATE.with(|s| s.borrow_mut().log.push(line));
}

unsafe extern "C" fn chunks(lo: *mut u64, hi: *mut u64, _bda: *mut u64, max: c_int) -> c_int {
    STATE.with(|s| {
        let s = s.borrow();
        for (i, (l, h)) in s.chunks.iter().enumerate().take(max as usize) {
            // SAFETY: the caller's arrays hold `max` entries.
            unsafe {
                *lo.add(i) = *l;
                *hi.add(i) = *h;
            }
        }
        s.chunks.len().min(max as usize) as c_int
    })
}

unsafe extern "C" fn buffer_at(_addr: u64) -> u64 {
    STATE.with(|s| s.borrow().buffer)
}

unsafe extern "C" fn watch_memory(_set: u32) -> *const u8 {
    STATE.with(|s| {
        let s = s.borrow();
        if s.slots.is_empty() {
            std::ptr::null()
        } else {
            s.slots.as_ptr().cast()
        }
    })
}

unsafe extern "C" fn module_at(addr: u64, name: *mut *const c_char, offset: *mut u64) -> c_int {
    if addr < 0x1000 {
        return 0;
    }
    // SAFETY: the caller's two results.
    unsafe {
        *name = c"main".as_ptr();
        *offset = addr - 0x1000;
    }
    1
}

fn put(text: &str, out: *mut c_char, size: usize) {
    assert!(text.len() < size);
    // SAFETY: the text and its NUL fit into `size` bytes.
    unsafe {
        out.copy_from(text.as_ptr().cast(), text.len());
        *out.add(text.len()) = 0;
    }
}

unsafe extern "C" fn texture_peek(id: c_int, out: *mut c_char, size: usize) {
    put(&format!("texture {id}"), out, size);
}

unsafe extern "C" fn texture_desc(id: c_int, out: *mut c_char, size: usize) {
    put(&format!("described {id}"), out, size);
}

unsafe extern "C" fn sampler_peek(id: c_int, out: *mut c_char, size: usize) {
    put(&format!("sampler {id}"), out, size);
}

unsafe extern "C" fn texture_image(id: c_int, state: *mut i32) -> *mut c_void {
    // SAFETY: the caller has room for three values.
    unsafe { state.copy_from([1, 0, 2].as_ptr(), 3) };
    std::ptr::without_provenance_mut(id as usize)
}

unsafe extern "C" fn texstats_room() -> c_int {
    STATE.with(|s| {
        s.borrow_mut().texstats_lines += 1;
        1
    })
}

unsafe extern "C" fn texstats_new(id: c_int) -> c_int {
    STATE.with(|s| {
        let seen = &mut s.borrow_mut().texstats_seen;
        let new = !seen.contains(&id);
        if new {
            seen.push(id);
        }
        c_int::from(new)
    })
}

unsafe extern "C" fn texstats_desc_new(_frag: u64, _binding: c_int, _id: c_int) -> c_int {
    1
}

unsafe extern "C" fn shadow_on() -> c_int {
    STATE.with(|s| c_int::from(s.borrow().shadow))
}

unsafe extern "C" fn sparse_run(addr: u64, len: u64, _physical: *mut u64) -> u64 {
    STATE.with(|s| match s.borrow().virtual_from {
        0 => 0,
        from if addr < from => 0,
        _ => len,
    })
}

unsafe extern "C" fn pool_at(addr: u64, lo: *mut u64, flags: *mut u32) -> u64 {
    STATE.with(|s| {
        let s = s.borrow();
        let hit = s.pools.iter().find(|p| (p.0..p.0 + p.1).contains(&addr));
        hit.map_or(0, |p| {
            // SAFETY: the caller's two results.
            unsafe { (*lo, *flags) = (p.0, p.2) };
            p.1
        })
    })
}

/// Bank 0 holds 100 + word in its first 16 words.
unsafe extern "C" fn segment_word(
    _state: *const c_void,
    bank: c_int,
    word: c_int,
    out: *mut u32,
) -> c_int {
    if bank != 0 || word >= 16 {
        return 0;
    }
    // SAFETY: the caller's result.
    unsafe { *out = 100 + word as u32 };
    1
}

unsafe extern "C" fn done() -> u64 {
    STATE.with(|s| s.borrow().done)
}

unsafe extern "C" fn tail_never() -> u32 {
    STATE.with(|s| s.borrow().never)
}

unsafe extern "C" fn tail_copy(
    addr: u64,
    len: u64,
    align: u64,
    _room: u64,
    out: *mut PnVkbCopy,
) -> c_int {
    STATE.with(|s| {
        let s = &mut *s.borrow_mut();
        if s.no_copies {
            return 0;
        }
        s.copies.push((addr, len));
        s.copied += 1;
        // SAFETY: the caller's result.
        unsafe {
            *out = PnVkbCopy {
                buffer: 1,
                offset: s.copied * align,
                size: 0,
                bytes: s.copy_into,
            }
        };
        1
    })
}

unsafe extern "C" fn released() -> u64 {
    STATE.with(|s| s.borrow().released.max(s.borrow().done))
}

unsafe extern "C" fn tail_wait(fence: u64) {
    STATE.with(|s| s.borrow_mut().waits.push(fence));
}

unsafe extern "C" fn updates() -> *mut PnRgUbQueue {
    STATE.with(|s| match &mut s.borrow_mut().updates {
        Some(q) => &raw mut **q,
        None => std::ptr::null_mut(),
    })
}
