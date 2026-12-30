// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest memory: what the CPU and the GPU see of each other's writes (`mem.alias`), what 10,000 pools and textures leave behind
//! (`mem.leak_10k`), and the checks that need a pool and the replay's queues (`queue.waits`, `buf.fill`).

use super::super::super::conf_fill::*;
use super::super::super::conf_memory::pn_vkb_conf_rss_breakdown;
use super::super::super::conf_submit::*;
use super::super::replay::*;
use super::super::scene::{LINEAR, RGBA8, map, plain, texture};
use super::super::written;
use super::scene::*;
use super::*;
use rt_scheduler::queue_sched::PnQueueSched;
use std::ptr::null_mut;
use std::time::Duration;

unsafe extern "C" {
    // vka_mem.c
    fn vka_mem_placed_bytes(peak: *mut u64) -> u64;
    fn vka_mem_unmap_stats(all: *mut u64, kept: *mut u64);
    // vka_worker.c, vka_dev.c
    static g_qs: PnQueueSched;
    fn vka_fence_queued() -> u64;
    fn vka_done() -> u64;
    fn gpb_event_cpu_signal();
    safe fn vka_worker_on() -> c_int;
    // rt-nvn
    safe fn pn_nvn_rec_note_waits();
}

unsafe extern "C" fn submit_on(queue: u64, list: *const u8) -> u64 {
    gpb_queue_activate(queue);
    gpb_sub_begin();
    // SAFETY: the check's list, which stays until its fence is done.
    unsafe { gpb_exec(list) };
    gpb_sub_commit()
}
unsafe extern "C" fn wait_for(fence: u64, ns: u64) -> bool {
    gpb_wait(fence, ns) != 0
}

/// The replay as a game's submissions reach it, with three queues that go with it.
pub(super) struct Host(pub PnVkbConfHost);

impl Host {
    pub fn new() -> Self {
        Host(PnVkbConfHost {
            submit: submit_on,
            wait: wait_for,
            queued: vka_fence_queued,
            done: vka_done,
            signalled: gpb_event_cpu_signal,
            sched: (&raw const g_qs).cast(),
            queues: [(); 3].map(|()| nvn_new_serial()),
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.0.queues.into_iter().for_each(|q| gpb_queue_forget(q));
    }
}

pub(super) fn alias(_: &mut Suite, out: &mut Outcome) -> Status {
    let Some(pool) = Pool::new(16 * MIB, c"conformance mem.alias") else {
        out.detail = "cannot allocate or map 16 MiB guest pool".into();
        return Status::Fail;
    };
    let device = vka_replay_device();
    if (device.placed != 0 || device.fd_alias != 0) && !pool.placed {
        out.detail = "driver reported placed/fd_alias but vka_addr failed".into();
        return Status::Fail;
    }
    let host = Host::new();
    // SAFETY: the replay's functions, and a pool of 16 MiB.
    let said = unsafe { pn_vkb_conf_alias(&host.0, pool.base) };
    let [ok1, right1, ok2, right2] = [
        PN_CONF_ALIAS_DONE1,
        PN_CONF_ALIAS_RIGHT1,
        PN_CONF_ALIAS_DONE2,
        PN_CONF_ALIAS_RIGHT2,
    ]
    .map(|bit| said & bit != 0);
    out.flag("pass1_ok", right1);
    out.flag("pass2_ok", right2);
    let mode = if vka_shadow_on() != 0 {
        "shadow_pool"
    } else if device.placed != 0 {
        "placed"
    } else if device.fd_alias != 0 {
        "fd_alias"
    } else {
        "mapped_fallback"
    };
    if !right1 || !right2 {
        let [ok1, m1, ok2, m2] = [ok1, right1, ok2, right2].map(c_int::from);
        out.detail = format!("mode={mode} ok1={ok1} m1={m1} ok2={ok2} m2={m2}");
        return Status::Fail;
    }
    out.detail = format!("mode={mode} 4 KiB CPU<->GPU alias & clear verified");
    Status::Pass
}

const LEAK_POOL: usize = 64 << 10;

/// A pool and a texture in it, there and gone; the GPU is given its address at one in so many.
fn cycle(mem: *mut u8, place: Option<&CStr>) {
    // SAFETY: the check's mapping; the texture is gone before its pool.
    unsafe {
        gpb_pool_add(mem.cast(), LEAK_POOL as u64);
        if let Some(why) = place {
            gpb_pool_need(mem.cast(), LEAK_POOL as u64, why.as_ptr());
        }
        let mut d = plain(RGBA8, LINEAR, 64, 64);
        d.stride = 256;
        drop(Image::new(texture(d, mem)));
        gpb_pool_del(mem.cast(), LEAK_POOL as u64);
    }
}

pub(super) fn leak(_: &mut Suite, out: &mut Outcome) -> Status {
    let mem = map(LEAK_POOL);
    if mem.is_null() {
        out.detail = "mmap failed".into();
        return Status::Fail;
    }
    // one-time internal buffers and tables settle
    for i in 0..200 {
        cycle(mem, (i & 63 == 0).then_some(c"mem.leak_10k warmup"));
    }
    gpb_finish();
    // The warmup's last finish can leave the driver paging its code in (Mali-G615: 11.7 MiB of libGLES_mali.so, racing the snapshot
    // below): wait for the file RSS to hold within 64 KiB for 200 ms, at most 1.5 s.
    let mut calm = 0;
    for _ in 0..60 {
        if calm >= 8 {
            break;
        }
        let before = pn_vkb_conf_rss_breakdown().file;
        std::thread::sleep(Duration::from_millis(25));
        let after = pn_vkb_conf_rss_breakdown().file;
        calm = if (after - before).abs() < 0.0625 {
            calm + 1
        } else {
            0
        };
    }
    let unmaps = || {
        let (mut all, mut kept) = (0, 0);
        // SAFETY: room for both.
        unsafe { vka_mem_unmap_stats(&mut all, &mut kept) };
        [all, kept]
    };
    // SAFETY: the peak is not asked for.
    let placed = || unsafe { vka_mem_placed_bytes(null_mut()) };
    let (placed0, rss0, parts0, unmaps0) =
        (placed(), resident(), pn_vkb_conf_rss_breakdown(), unmaps());
    const CYCLES: u32 = 10_000;
    for i in 0..CYCLES {
        cycle(mem, (i & 127 == 0).then_some(c"mem.leak_10k"));
        if i % 1000 == 999 {
            gpb_finish();
        }
    }
    gpb_finish();
    let placed1 = placed();
    // SAFETY: the check's mapping, which nothing uses any more.
    unsafe { unmap(mem, LEAK_POOL) };
    let (drift, parts1, unmaps1) = (resident() - rss0, pn_vkb_conf_rss_breakdown(), unmaps());
    let delta = placed1 as i64 - placed0 as i64;
    out.number("cycles", CYCLES);
    out.decimal("rss_delta_mb", drift, 3);
    out.number("placed_delta_b", delta);
    let [all, kept] = [0, 1].map(|i| unmaps1[i].saturating_sub(unmaps0[i]));
    out.detail = format!(
        "10,000 cycles rss_delta={drift:.2} MiB (anon={:.2} file={:.2} shmem={:.2}) placed_delta={delta} B um_kept={kept}/{all}",
        parts1.anon - parts0.anon,
        parts1.file - parts0.file,
        parts1.shmem - parts0.shmem
    );
    if delta > 0 || drift > 4.0 {
        Status::Fail
    } else {
        Status::Pass
    }
}

type Check = unsafe fn(&PnVkbConfHost, *mut u8, *mut c_char, usize) -> bool;

fn in_pool(out: &mut Outcome, size: usize, check: Check) -> Status {
    let Some(pool) = Pool::new(size, c"conformance check") else {
        out.detail = "no pool".into();
        return Status::Fail;
    };
    let host = Host::new();
    let mut right = false;
    // SAFETY: the pool's memory, the replay's functions, and room for the text.
    out.detail = written(256, |to, n| unsafe {
        pool.base.write_bytes(0, pool.size);
        right = check(&host.0, pool.base, to, n);
    });
    out.flag("bad_count", !right);
    if right { Status::Pass } else { Status::Fail }
}

/// A game's waits between its queues, through the replay worker.
pub(super) fn queue_waits(_: &mut Suite, out: &mut Outcome) -> Status {
    if vka_worker_on() == 0 {
        out.detail = "no replay worker".into();
        return Status::Skip;
    }
    pn_nvn_rec_note_waits(); // as recording a wait does
    in_pool(out, PN_CONF_WAITS_BYTES, pn_vkb_conf_waits)
}

/// A game's buffer clears.
pub(super) fn buffer_fills(_: &mut Suite, out: &mut Outcome) -> Status {
    in_pool(out, PN_CONF_FILL_BYTES, pn_vkb_conf_fills)
}
