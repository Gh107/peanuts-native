// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_sdk16.c.
//! `nn::vi`'s vsync event, and the memory of an indirect layer (an applet's picture handed to the game to draw).
//!
//! A host thread fires the event at 60 Hz (`DM_VSYNC_HZ`), and in the panel's measured refreshes while they are known: a game that also waits for
//! its presents would see the two drift against each other (0.28 % apart on a 59.83 Hz panel: one tick every six seconds). Super Mario Galaxy 2
//! runs the Wii's VI retrace, and with it each emulated frame, on this event.

use super::native::{HostThread, QOS_USER_INTERACTIVE, helper_class};
use super::offline::OK;
use super::{die, lock, takeovers};
use rt_config::env_store::vsync_hz;
use rt_config::log::log;
use std::ffi::{c_int, c_void};
use std::sync::Mutex;

unsafe extern "C" {
    safe fn now_ns() -> u64;
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_system_event_binding(event: *mut c_void) -> u64;
    safe fn hle_signal_system_event_binding(binding: u64) -> c_int;
    /// `vka_present.c`: the panel's measured refresh for a period that is a whole number of them (`DM_VK_PACE_PANEL`), else the period.
    safe fn vka_panel_tick(period: u64) -> u64;
    /// rt-scheduler `latency.rs`: how far the ticks move once (`DM_VK_LATENCY`).
    safe fn pn_sched_latency_slip(seen: &mut u64) -> u64;
}

/// The bindings with a thread, one for each lifetime of a binding: a repeated request must not double its rate, and a destroyed event retires its
/// thread even when another service uses the same guest storage and handle number again before the next tick (MacNativeGames dab728a).
static RUNNING: Mutex<Vec<u64>> = Mutex::new(Vec::new());

struct Vsync {
    event: *mut c_void,
    binding: u64,
}

extern "C" fn tick(vsync: *mut c_void) -> *mut c_void {
    // SAFETY: the one that started this thread, which owns it.
    let vsync = unsafe { Box::from_raw(vsync.cast::<Vsync>()) };
    helper_class(QOS_USER_INTERACTIVE); // the game paces its frames on this event
    let wanted = vsync_hz();
    let refresh = (1e9 / wanted.unwrap_or(60.0)) as u64;
    let mut period = refresh;
    let mut next = now_ns() + period;
    let mut seen = 0;
    loop {
        let now = now_ns();
        if next > now {
            let time = libc::timespec {
                tv_sec: ((next - now) / 1_000_000_000) as _,
                tv_nsec: ((next - now) % 1_000_000_000) as _,
            };
            // SAFETY: a time to sleep; how much was left is not asked for.
            unsafe { libc::nanosleep(&time, std::ptr::null_mut()) };
        }
        if hle_signal_system_event_binding(vsync.binding) == 0 {
            break;
        }
        if wanted.is_none() {
            period = vka_panel_tick(refresh);
        }
        next = next.wrapping_add(period.wrapping_add(pn_sched_latency_slip(&mut seen)));
        let now = now_ns();
        if now > next.wrapping_add(4 * period) {
            next = now + period; // it does not catch up from far behind
        }
    }
    lock(&RUNNING).retain(|b| *b != vsync.binding);
    log(format_args!(
        "vi: vsync event {:p} destroyed by the game, its thread ends",
        vsync.event
    ));
    std::ptr::null_mut()
}

unsafe extern "C" fn vsync_event(event: *mut c_void) -> u32 {
    // SAFETY: the game's event.
    let binding = unsafe {
        hle_bind_system_event(event, 1);
        hle_system_event_binding(event)
    };
    let mut running = lock(&RUNNING);
    let has_thread = running.contains(&binding);
    if !has_thread {
        running.push(binding);
        let vsync = Box::into_raw(Box::new(Vsync { event, binding }));
        match HostThread::start(tick, vsync.cast(), 0) {
            Some(thread) => thread.detach(),
            None => die(format_args!("cannot start the vsync thread")),
        }
    }
    drop(running);
    log(format_args!(
        "vi::GetDisplayVsyncEvent: {event:p} signalled by the host at 60 Hz{}",
        if has_thread {
            " (its thread already runs)"
        } else {
            ""
        }
    ));
    OK
}

/// The console asks the vi service. Super Mario 3D World + Bowser's Fury's inline keyboard asks for 1280x720.
unsafe extern "C" fn indirect_image(
    size: *mut usize,
    align: *mut usize,
    width: c_int,
    height: c_int,
) -> u32 {
    let [width, height] = [width, height].map(|n| usize::try_from(n).unwrap_or(0));
    let bytes = width.wrapping_mul(height).wrapping_mul(4);
    // SAFETY: the game's.
    unsafe {
        size.write(bytes.wrapping_add(0xfff) & !0xfff);
        align.write(0x1000);
    }
    OK
}

takeovers! { pn_hle_vsync_force:
    c"_ZN2nn2vi33GetIndirectImageMemoryRequirementEPmS1_ii" => indirect_image, c"indirect layer image memory: RGBA8 linear, 4 KB aligned";
    c"_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE" => vsync_event, c"vsync event: a host thread signals it at 60 Hz";
}
