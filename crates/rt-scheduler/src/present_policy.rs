// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Swapchain acquire and pre-submission wait policy, acquire-timeout recovery and picture-fit
//! rectangle policy for the Android Vulkan present path (`vka_present.c`).

use crate::pace::write_cstr_trunc;
use std::ffi::c_char;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Consecutive `VK_TIMEOUT` acquire results before recreating the swapchain.
pub const PN_ACQ_TIMEOUTS: i32 = 3;

/// `VkPresentModeKHR` value for `VK_PRESENT_MODE_MAILBOX_KHR`.
pub const PN_VK_PRESENT_MODE_MAILBOX_KHR: u32 = 1;

/// `VkPresentModeKHR` value for `VK_PRESENT_MODE_FIFO_KHR`.
pub const PN_VK_PRESENT_MODE_FIFO_KHR: u32 = 2;

/// Select the swapchain present mode (`VkPresentModeKHR`).
///
/// Returns [`PN_VK_PRESENT_MODE_MAILBOX_KHR`] (`1`) only when both requested
/// and supported by the surface; otherwise returns [`PN_VK_PRESENT_MODE_FIFO_KHR`] (`2`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pick_present_mode(want_mailbox: bool, has_mailbox: bool) -> u32 {
    if want_mailbox && has_mailbox {
        PN_VK_PRESENT_MODE_MAILBOX_KHR
    } else {
        PN_VK_PRESENT_MODE_FIFO_KHR
    }
}

/// Track consecutive `VK_TIMEOUT` results from `vkAcquireNextImageKHR`.
///
/// Resets `*n` to `0` when `timed_out` is `false`. Otherwise increments `*n`
/// (saturating on overflow); once `*n` reaches [`PN_ACQ_TIMEOUTS`], resets
/// `*n` to `0` and returns `true` so the caller recreates the swapchain.
/// Returns `false` if `n` is null.
///
/// # Safety
/// `n` must be null or point to a valid, writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_acq_timeout(n: *mut i32, timed_out: bool) -> bool {
    if n.is_null() {
        return false;
    }
    // SAFETY: caller guarantees `n` is valid and writable when non-null.
    let count = unsafe { &mut *n };
    if !timed_out {
        *count = 0;
        return false;
    }
    *count = count.saturating_add(1);
    if *count < PN_ACQ_TIMEOUTS {
        return false;
    }
    *count = 0;
    true
}

const VK_SUCCESS: i32 = 0;
const VK_TIMEOUT: i32 = 2;
const VK_SUBOPTIMAL_KHR: i32 = 1_000_001_003;

/// The acquire gets no fence, and nothing waits for the image on the CPU.
pub const PN_ACQ_FENCE_NONE: i32 = 0;
/// The acquire gets the slot's fence as it is (unsignalled, no acquire has it).
pub const PN_ACQ_FENCE_TAKE: i32 = 1;
/// The acquire gets the slot's fence once the caller has reset it.
pub const PN_ACQ_FENCE_RESET: i32 = 2;

/// The longest CPU wait for an acquired image. A game's present holds the image before it for a few
/// refreshes at most (100 ms is a 10 fps game's period). Past it the presentation engine is not
/// giving images back, and the copy goes to the queue behind its semaphore: a frame that waits there
/// is no later than one that waits here, and whoever waits for this present's ticket goes on.
const ACQ_WAIT_MAX_NS: u64 = 100_000_000;
/// One step of that wait, after which the caller looks for a GPU hang.
const ACQ_WAIT_STEP_NS: u64 = 20_000_000;

/// What an acquire does with its slot's fence (`DM_VK_ACQ_CPU_WAIT`): one of `PN_ACQ_FENCE_*`.
///
/// `taken` says that an earlier acquire took the fence since its last reset ([`pn_sched_acq_took`]);
/// `status` is then its `vkGetFenceStatus`, and only a signalled fence is reset. One still pending
/// (a wait that ran out) or on a lost device stays untouched, and the acquire goes without.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_acq_fence_use(on: bool, taken: bool, status: i32) -> i32 {
    match (on, taken, status) {
        (true, false, _) => PN_ACQ_FENCE_TAKE,
        (true, true, VK_SUCCESS) => PN_ACQ_FENCE_RESET,
        _ => PN_ACQ_FENCE_NONE,
    }
}

/// Whether an acquire that returned `result` took its semaphore and fence: only one that acquired an
/// image did. A timeout, an out-of-date swapchain, a lost surface and every other error leave both
/// as they were.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_acq_took(result: i32) -> bool {
    matches!(result, VK_SUCCESS | VK_SUBOPTIMAL_KHR)
}

/// The next step in ns of the CPU wait for an acquired image, `0` = go on to the submission.
///
/// `result` is the last step's `vkWaitForFences` result (`VK_TIMEOUT` before the first). The wait
/// ends with the image free, with an error, with a GPU hang, and after 100 ms in all.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_acq_wait_step(result: i32, waited_ns: u64, hung: bool) -> u64 {
    if result != VK_TIMEOUT || hung {
        return 0;
    }
    ACQ_WAIT_MAX_NS
        .saturating_sub(waited_ns)
        .min(ACQ_WAIT_STEP_NS)
}

/// The CPU waits for acquired images since the last statistics line. The present thread adds, the
/// game's thread takes: a wait noted while a line is written may count in either.
struct AcqWaits {
    n: AtomicU64,
    sum_ns: AtomicU64,
    max_ns: AtomicU64,
    unfinished: AtomicU64,
}

impl AcqWaits {
    const fn new() -> Self {
        Self {
            n: AtomicU64::new(0),
            sum_ns: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
            unfinished: AtomicU64::new(0),
        }
    }

    fn note(&self, waited_ns: u64, unfinished: bool) {
        self.n.fetch_add(1, Ordering::Relaxed);
        self.sum_ns.fetch_add(waited_ns, Ordering::Relaxed);
        self.max_ns.fetch_max(waited_ns, Ordering::Relaxed);
        self.unfinished
            .fetch_add(u64::from(unfinished), Ordering::Relaxed);
    }

    /// The part of the statistics line, empty when nothing waited (the switch is off); starts over.
    fn take_text(&self) -> String {
        let n = self.n.swap(0, Ordering::Relaxed);
        let sum = self.sum_ns.swap(0, Ordering::Relaxed);
        let max = self.max_ns.swap(0, Ordering::Relaxed);
        let unfinished = self.unfinished.swap(0, Ordering::Relaxed);
        if n == 0 {
            return String::new();
        }
        format!(
            "; CPU wait for the swapchain image {:.2} ms on average, {:.2} at most ({n} presents, {unfinished} went on without it)",
            sum as f64 / 1e6 / n as f64,
            max as f64 / 1e6
        )
    }
}

static ACQ_WAITS: AcqWaits = AcqWaits::new();

/// Note one CPU wait for an acquired image, `unfinished` when the image was not free at its end.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_acq_wait_note(waited_ns: u64, unfinished: bool) {
    ACQ_WAITS.note(waited_ns, unfinished);
}

/// Write the waits noted since the last call into `b[..n]` as a part of the `panel` line (empty when
/// there were none) and start over. NUL-terminated when `b` is non-null and `n > 0`.
///
/// # Safety
/// `b` must be null or point to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_acq_wait_text(b: *mut c_char, n: usize) {
    if b.is_null() || n == 0 {
        return;
    }
    // SAFETY: caller guarantees `b` points to `n` writable bytes.
    let dst = unsafe { std::slice::from_raw_parts_mut(b.cast::<u8>(), n) };
    write_cstr_trunc(dst, &ACQ_WAITS.take_text());
}

/// Presents in one line of [`pn_sched_gate_wait_note`].
const GATE_WINDOW: u64 = 600;

/// The presents' waits for a gate to open (`DM_VK_PRESENT_GATE_WAIT`) since the last line.
struct GateWaits {
    n: u64,
    waited: u64,
    left: u64,
    sum_ns: u64,
    max_ns: u64,
}

impl GateWaits {
    const fn new() -> Self {
        Self {
            n: 0,
            waited: 0,
            left: 0,
            sum_ns: 0,
            max_ns: 0,
        }
    }

    /// The line after [`GATE_WINDOW`] presents, when one of them met a gate; starts over then.
    fn note(&mut self, waited_ns: u64, waited: bool, left: bool, on: bool) -> Option<String> {
        self.n += 1;
        self.waited += u64::from(waited);
        self.left += u64::from(left);
        self.sum_ns += waited_ns;
        self.max_ns = self.max_ns.max(waited_ns);
        if self.n < GATE_WINDOW {
            return None;
        }
        let w = std::mem::replace(self, Self::new());
        (w.waited != 0 || w.left != 0).then(|| {
            format!(
                "present: {} of {} frames waited for a gate to open ({:.2} ms on average, {:.1} at most), {} went on with one still pending{}",
                w.waited,
                w.n,
                w.sum_ns as f64 / 1e6 / w.waited.max(1) as f64,
                w.max_ns as f64 / 1e6,
                w.left,
                if on { "" } else { " (DM_VK_PRESENT_GATE_WAIT=0: not waited for)" }
            )
        })
    }
}

static GATE_WAITS: Mutex<GateWaits> = Mutex::new(GateWaits::new());

/// Note one present: whether it `waited` for a gate to open and how long, whether it `left` one
/// pending, and whether that wait is `on`. True: `b[..n]` holds a line to log, NUL-terminated.
///
/// # Safety
/// `b` must be null or point to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gate_wait_note(
    waited_ns: u64,
    waited: bool,
    left: bool,
    on: bool,
    b: *mut c_char,
    n: usize,
) -> bool {
    let line = GATE_WAITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .note(waited_ns, waited, left, on);
    let Some(line) = line.filter(|_| !b.is_null() && n != 0) else {
        return false;
    };
    // SAFETY: the caller guarantees `n` writable bytes at a `b` that is not null.
    let dst = unsafe { std::slice::from_raw_parts_mut(b.cast::<u8>(), n) };
    write_cstr_trunc(dst, &line);
    true
}

/// Whether the present thread waits on the CPU for the frame's timeline value before it takes the
/// queue lock: `env` (`DM_VK_PRESENT_PREWAIT`) decides when it is not negative; else always, except
/// with host-signalled timelines, `DM_VK_PRESENT_TL_NO_PREWAIT` and no frame generation.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_present_prewait(
    env: i32,
    tl_host: bool,
    tl_no_prewait: bool,
    frame_generation: bool,
) -> bool {
    if env >= 0 {
        env != 0
    } else {
        !(tl_host && tl_no_prewait) || frame_generation
    }
}

/// The bit of `DM_VK_PRESENT_ORDER` in the pacing options.
pub const PN_SCHED_PRESENT_ORDER: u32 = 16;

/// How many semaphores the submission of the present's copy waits for: 2 the acquired image's and the frame's timeline
/// value `fence` (0 = none), 1 the image's alone.
///
/// With [`PN_SCHED_PRESENT_ORDER`] among the `options`, a present that did not wait on the CPU (`prewaited`) leaves the
/// frame's value out when its last submission is on the queue already (`queued`): the queue runs its work in order and the
/// copy begins with a barrier. A wait for a value that is still to come can block the submission with the queue lock held
/// (Turnip on KGSL), and a wait on the CPU lets the next frame's work reach the queue before the copy. Not while a gate holds
/// the queue (`gated`): the driver would hold the copy back behind it while Android shows the image.
/// After Asterwake by Link-248 (GPL-3.0, 6d0b947028f3).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_present_waits(
    options: u32,
    prewaited: bool,
    gated: bool,
    fence: u64,
    queued: u64,
) -> u32 {
    let by_order = options & PN_SCHED_PRESENT_ORDER != 0 && !prewaited && !gated && fence <= queued;
    if fence == 0 || by_order { 1 } else { 2 }
}

/// The width a crop of `cw x ch` is fitted as: `ch` times `DM_VK_PICTURE_ASPECT`
/// (`width << 16 | height`), or `cw` when either half of it is `0` (not set).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_fit_width(aspect_packed: u32, cw: i32, ch: i32) -> i32 {
    let (aw, ah) = (
        i64::from(aspect_packed >> 16),
        i64::from(aspect_packed & 0xFFFF),
    );
    if aw == 0 || ah == 0 {
        cw
    } else {
        (i64::from(ch) * aw / ah) as i32
    }
}

/// Normalize a picture-size percentage into `[50, 100]`.
///
/// Values `<= 0` or `> 100` mean unset and resolve to `100`; values in
/// `1..50` clamp up to `50`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_fit_size(pct: i32) -> i32 {
    if pct <= 0 || pct > 100 {
        100
    } else if pct < 50 {
        50
    } else {
        pct
    }
}

/// Compute the destination rectangle `[x, y, w, h]` for the presented picture
/// within a display of size `ew x eh` from a source crop of size `cw x ch`.
///
/// Fit (the default) preserves the crop's aspect ratio at the largest size that
/// fits inside `ew x eh`; `stretch` fills the whole display; `size_pct` (normalized
/// by [`pn_sched_fit_size`]) then scales the rectangle; and `(place_x, place_y)`
/// place it in the free space in `1/10000` units (`5000` = centred).
/// Does nothing if `out_r` is null.
///
/// # Safety
/// `out_r` must be null or point to at least 4 writable `i32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_fit_rect(
    ew: i32,
    eh: i32,
    cw: i32,
    ch: i32,
    stretch: bool,
    size_pct: i32,
    place_x: i32,
    place_y: i32,
    out_r: *mut i32,
) {
    if out_r.is_null() {
        return;
    }
    let cw = if cw <= 0 { 1 } else { cw };
    let ch = if ch <= 0 { 1 } else { ch };
    let pct = pn_sched_fit_size(size_pct);
    let (mut dw, mut dh) = if stretch {
        (ew, eh)
    } else {
        let sx = f64::from(ew) / f64::from(cw);
        let sy = f64::from(eh) / f64::from(ch);
        let s = if sx < sy { sx } else { sy };
        let w = (f64::from(cw) * s + 0.5) as i32;
        let h = (f64::from(ch) * s + 0.5) as i32;
        (w.min(ew), h.min(eh))
    };
    if pct < 100 {
        dw = (i64::from(dw) * i64::from(pct) / 100) as i32;
        dh = (i64::from(dh) * i64::from(pct) / 100) as i32;
    }
    dw = dw.max(1);
    dh = dh.max(1);
    let x = (i64::from(ew - dw) * i64::from(place_x) / 10000) as i32;
    let y = (i64::from(eh - dh) * i64::from(place_y) / 10000) as i32;
    // SAFETY: caller guarantees `out_r` points to at least 4 writable `i32`s when non-null.
    unsafe {
        *out_r = x;
        *out_r.add(1) = y;
        *out_r.add(2) = dw;
        *out_r.add(3) = dh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mirrors the nine arguments of `pn_sched_fit_rect`, so each case reads as its C call did.
    #[allow(clippy::too_many_arguments)]
    fn fit(
        ew: i32,
        eh: i32,
        cw: i32,
        ch: i32,
        stretch: bool,
        size_pct: i32,
        place_x: i32,
        place_y: i32,
    ) -> [i32; 4] {
        let mut r = [-1; 4];
        // SAFETY: `r` has 4 writable `i32` elements.
        unsafe {
            pn_sched_fit_rect(
                ew,
                eh,
                cw,
                ch,
                stretch,
                size_pct,
                place_x,
                place_y,
                r.as_mut_ptr(),
            );
        }
        r
    }

    #[test]
    fn pick_present_mode_truth_table() {
        assert_eq!(
            pn_sched_pick_present_mode(false, false),
            PN_VK_PRESENT_MODE_FIFO_KHR
        );
        assert_eq!(
            pn_sched_pick_present_mode(false, true),
            PN_VK_PRESENT_MODE_FIFO_KHR
        );
        assert_eq!(
            pn_sched_pick_present_mode(true, false),
            PN_VK_PRESENT_MODE_FIFO_KHR
        );
        assert_eq!(
            pn_sched_pick_present_mode(true, true),
            PN_VK_PRESENT_MODE_MAILBOX_KHR
        );
    }

    #[test]
    fn acq_fence_goes_to_the_acquire_only_when_free() {
        const VK_NOT_READY: i32 = 1;
        const VK_ERROR_DEVICE_LOST: i32 = -4;
        for status in [VK_SUCCESS, VK_NOT_READY, VK_ERROR_DEVICE_LOST] {
            assert_eq!(
                pn_sched_acq_fence_use(false, false, status),
                PN_ACQ_FENCE_NONE
            );
            assert_eq!(
                pn_sched_acq_fence_use(false, true, status),
                PN_ACQ_FENCE_NONE
            );
            assert_eq!(
                pn_sched_acq_fence_use(true, false, status),
                PN_ACQ_FENCE_TAKE
            );
        }
        assert_eq!(
            pn_sched_acq_fence_use(true, true, VK_SUCCESS),
            PN_ACQ_FENCE_RESET
        );
        assert_eq!(
            pn_sched_acq_fence_use(true, true, VK_NOT_READY),
            PN_ACQ_FENCE_NONE
        );
        assert_eq!(
            pn_sched_acq_fence_use(true, true, VK_ERROR_DEVICE_LOST),
            PN_ACQ_FENCE_NONE
        );
    }

    #[test]
    fn acq_took_only_with_an_image() {
        assert!(pn_sched_acq_took(VK_SUCCESS));
        assert!(pn_sched_acq_took(VK_SUBOPTIMAL_KHR));
        // NOT_READY, TIMEOUT, OUT_OF_HOST_MEMORY, DEVICE_LOST, SURFACE_LOST, OUT_OF_DATE
        for r in [1, VK_TIMEOUT, -1, -4, -1_000_000_000, -1_000_001_004] {
            assert!(!pn_sched_acq_took(r), "{r}");
        }
    }

    /// One slot's fence over a run of acquires, as `present_one` drives it; panics where Vulkan
    /// would forbid the call (a reset or an acquire of a fence that is pending).
    #[test]
    fn acq_fence_life_over_every_acquire_result() {
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Fence {
            Idle,
            Pending,
            Signalled,
        }
        let (mut fence, mut taken) = (Fence::Idle, false);
        let mut waited = 0;
        // (switch on, acquire result, the image comes back before the slot's next turn)
        let turns = [
            (true, VK_SUCCESS, true),
            (true, VK_TIMEOUT, true), // nothing acquired: the fence stays free
            (true, -1_000_001_004, true), // out of date, then a new swapchain
            (true, VK_SUBOPTIMAL_KHR, true),
            (true, VK_SUCCESS, false), // the wait ran out
            (true, VK_SUCCESS, true),  // so this acquire goes without the fence
            (false, VK_SUCCESS, true), // switched off with the fence signalled
            (false, VK_SUCCESS, true),
            (true, VK_SUCCESS, true),
            (true, -4, true),
        ];
        for (on, result, comes_back) in turns {
            let status = if fence == Fence::Signalled {
                VK_SUCCESS
            } else {
                1
            };
            let used = pn_sched_acq_fence_use(on, taken, status);
            if used == PN_ACQ_FENCE_RESET {
                assert_ne!(fence, Fence::Pending, "reset under an acquire");
                fence = Fence::Idle;
            }
            if used == PN_ACQ_FENCE_NONE {
                if comes_back && fence == Fence::Pending {
                    fence = Fence::Signalled;
                }
                continue;
            }
            assert_eq!(
                fence,
                Fence::Idle,
                "an acquire got a fence that is not free"
            );
            taken = pn_sched_acq_took(result);
            if taken {
                fence = if comes_back {
                    Fence::Signalled
                } else {
                    Fence::Pending
                };
                waited += 1;
            }
        }
        assert_eq!(waited, 4);
        assert_eq!((fence, taken), (Fence::Idle, false));
    }

    #[test]
    fn acq_wait_is_bounded_and_ends_on_every_result() {
        // The image never comes back: steps of 20 ms, 100 ms in all
        let (mut waited, mut steps) = (0, 0);
        loop {
            let step = pn_sched_acq_wait_step(VK_TIMEOUT, waited, false);
            if step == 0 {
                break;
            }
            assert!(step <= ACQ_WAIT_STEP_NS);
            waited += step;
            steps += 1;
        }
        assert_eq!((waited, steps), (ACQ_WAIT_MAX_NS, 5));
        // A step that overslept shortens the last one, and never wraps past the bound
        assert_eq!(
            pn_sched_acq_wait_step(VK_TIMEOUT, 95_000_000, false),
            5_000_000
        );
        assert_eq!(pn_sched_acq_wait_step(VK_TIMEOUT, 250_000_000, false), 0);
        // The image free, a lost device, a GPU hang
        assert_eq!(pn_sched_acq_wait_step(VK_SUCCESS, 0, false), 0);
        assert_eq!(pn_sched_acq_wait_step(-4, 0, false), 0);
        assert_eq!(pn_sched_acq_wait_step(VK_TIMEOUT, 0, true), 0);
    }

    #[test]
    fn acq_wait_text_gives_mean_and_longest_once() {
        let w = AcqWaits::new();
        assert_eq!(w.take_text(), "");
        w.note(2_000_000, false);
        w.note(0, false);
        w.note(100_000_000, true);
        assert_eq!(
            w.take_text(),
            "; CPU wait for the swapchain image 34.00 ms on average, 100.00 at most (3 presents, 1 went on without it)"
        );
        assert_eq!(w.take_text(), "");
    }

    #[test]
    fn acq_wait_text_fills_the_c_buffer() {
        // The only test that touches the process-wide counters
        let mut b = [0x7f; 160];
        pn_sched_acq_wait_note(1_500_000, false);
        // SAFETY: `b` has the length given; null and empty buffers are ignored.
        let s = unsafe {
            pn_sched_acq_wait_text(core::ptr::null_mut(), 8);
            pn_sched_acq_wait_text(b.as_mut_ptr(), 0);
            pn_sched_acq_wait_text(b.as_mut_ptr(), b.len());
            std::ffi::CStr::from_ptr(b.as_ptr())
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert!(
            s.starts_with("; CPU wait for the swapchain image 1.50 ms on average"),
            "{s}"
        );
        // SAFETY: as above.
        unsafe { pn_sched_acq_wait_text(b.as_mut_ptr(), b.len()) };
        assert_eq!(b[0], 0);
    }

    #[test]
    fn gate_waits_make_a_line_every_600_presents_that_met_one() {
        let mut g = GateWaits::new();
        for _ in 0..600 {
            assert_eq!(g.note(0, false, false, true), None, "no gate: no line");
        }
        for i in 0..599 {
            assert_eq!(
                g.note(2_000_000 * u64::from(i < 2), i < 2, false, true),
                None
            );
        }
        assert_eq!(
            g.note(5_000_000, true, true, true).as_deref(),
            Some(
                "present: 3 of 600 frames waited for a gate to open (3.00 ms on average, 5.0 at most), 1 went on with one still pending"
            )
        );
        for _ in 0..599 {
            assert_eq!(g.note(0, false, true, false), None);
        }
        assert_eq!(
            g.note(0, false, true, false).as_deref(),
            Some(
                "present: 0 of 600 frames waited for a gate to open (0.00 ms on average, 0.0 at most), 600 went on with one still pending (DM_VK_PRESENT_GATE_WAIT=0: not waited for)"
            )
        );
    }

    #[test]
    fn present_prewait_matches_the_c_expression() {
        for env in [-1, 0, 1, 2] {
            for bits in 0..8 {
                let (tl_host, no_pw, fg) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
                // vka_present.c before the move: pw_env >= 0 ? pw_env : (prewait || g_fg_on)
                let prewait = !(tl_host && no_pw);
                let was = if env >= 0 { env != 0 } else { prewait || fg };
                assert_eq!(pn_sched_present_prewait(env, tl_host, no_pw, fg), was);
            }
        }
        assert!(!pn_sched_present_prewait(-1, true, true, false));
        assert!(pn_sched_present_prewait(-1, true, true, true));
    }

    #[test]
    fn the_copy_goes_by_the_queues_order_only_where_that_is_enough() {
        let waits = |options, prewaited, gated, fence| {
            pn_sched_present_waits(options, prewaited, gated, fence, 100)
        };
        assert_eq!(waits(PN_SCHED_PRESENT_ORDER, false, false, 100), 1);
        assert_eq!(waits(0, false, false, 100), 2, "off");
        assert_eq!(waits(!PN_SCHED_PRESENT_ORDER, false, false, 100), 2, "off");
        assert_eq!(
            waits(PN_SCHED_PRESENT_ORDER, true, false, 100),
            2,
            "the CPU waited"
        );
        assert_eq!(waits(PN_SCHED_PRESENT_ORDER, false, true, 100), 2, "a gate");
        assert_eq!(
            waits(PN_SCHED_PRESENT_ORDER, false, false, 101),
            2,
            "not queued yet"
        );
        for options in [0, PN_SCHED_PRESENT_ORDER] {
            assert_eq!(waits(options, false, false, 0), 1, "no frame to wait for");
        }
    }

    #[test]
    fn fit_width_takes_the_aspect_when_set() {
        assert_eq!(pn_sched_fit_width(0, 1920, 1080), 1920);
        assert_eq!(pn_sched_fit_width(4 << 16, 1920, 1080), 1920);
        assert_eq!(pn_sched_fit_width(3, 1920, 1080), 1920);
        assert_eq!(pn_sched_fit_width(4 << 16 | 3, 1920, 1080), 1440);
        assert_eq!(pn_sched_fit_width(16 << 16 | 9, 1440, 1080), 1920);
        // Past 32 bits before the division, as with C's 64-bit long
        assert_eq!(pn_sched_fit_width(0xFFFF_FFFF, 1920, 100_000), 100_000);
    }

    #[test]
    fn acq_timeout_null_returns_false() {
        // SAFETY: null pointer is explicitly handled.
        assert!(!unsafe { pn_sched_acq_timeout(core::ptr::null_mut(), false) });
        // SAFETY: null pointer is explicitly handled.
        assert!(!unsafe { pn_sched_acq_timeout(core::ptr::null_mut(), true) });
    }

    #[test]
    fn acq_timeout_non_timeouts_stay_zero() {
        let mut n = 0;
        let mut made = 0;
        for _ in 0..1000 {
            // SAFETY: `n` is a valid mutable local.
            made += i32::from(unsafe { pn_sched_acq_timeout(&mut n, false) });
        }
        assert_eq!(made, 0);
        assert_eq!(n, 0);
    }

    #[test]
    fn acq_timeout_triggers_at_threshold_and_resets() {
        let mut n = 0;
        for i in 1..PN_ACQ_TIMEOUTS {
            // SAFETY: `n` is a valid mutable local.
            assert!(
                !unsafe { pn_sched_acq_timeout(&mut n, true) },
                "timeout {i} of {PN_ACQ_TIMEOUTS} should not recreate"
            );
            assert_eq!(n, i);
        }
        // SAFETY: `n` is a valid mutable local.
        assert!(unsafe { pn_sched_acq_timeout(&mut n, true) });
        assert_eq!(n, 0);

        let mut made = 0;
        for _ in 0..(10 * PN_ACQ_TIMEOUTS) {
            // SAFETY: `n` is a valid mutable local.
            made += i32::from(unsafe { pn_sched_acq_timeout(&mut n, true) });
        }
        assert_eq!(made, 10);
        assert_eq!(n, 0);
    }

    #[test]
    fn acq_timeout_interleaved_success_resets_streak() {
        let mut n = 0;
        let mut made = 0;
        for i in 0..100 {
            let timed_out = i % PN_ACQ_TIMEOUTS != 0;
            // SAFETY: `n` is a valid mutable local.
            made += i32::from(unsafe { pn_sched_acq_timeout(&mut n, timed_out) });
        }
        assert_eq!(made, 0);

        // Non-timeout resets a near-threshold streak immediately.
        n = PN_ACQ_TIMEOUTS - 1;
        // SAFETY: `n` is a valid mutable local.
        assert!(!unsafe { pn_sched_acq_timeout(&mut n, false) });
        assert_eq!(n, 0);
        // SAFETY: `n` is a valid mutable local.
        assert!(!unsafe { pn_sched_acq_timeout(&mut n, true) });
        assert_eq!(n, 1);
    }

    #[test]
    fn acq_timeout_saturates_at_i32_max() {
        let mut n = i32::MAX;
        // SAFETY: `n` is a valid mutable local.
        assert!(unsafe { pn_sched_acq_timeout(&mut n, true) });
        assert_eq!(n, 0);
    }

    #[test]
    fn fit_size_clamps_and_normalizes() {
        assert_eq!(pn_sched_fit_size(-10), 100);
        assert_eq!(pn_sched_fit_size(0), 100);
        assert_eq!(pn_sched_fit_size(1), 50);
        assert_eq!(pn_sched_fit_size(40), 50);
        assert_eq!(pn_sched_fit_size(49), 50);
        assert_eq!(pn_sched_fit_size(50), 50);
        assert_eq!(pn_sched_fit_size(75), 75);
        assert_eq!(pn_sched_fit_size(100), 100);
        assert_eq!(pn_sched_fit_size(101), 100);
        assert_eq!(pn_sched_fit_size(120), 100);
    }

    #[test]
    fn fit_rect_picture_fit_parity() {
        // 16:9 on 20:9 display
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 100, 5000, 5000),
            [240, 0, 1920, 1080]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 100, 0, 5000),
            [0, 0, 1920, 1080]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 100, 10000, 5000),
            [480, 0, 1920, 1080]
        );

        // 16:9 on 4:3 display
        assert_eq!(
            fit(1200, 900, 1920, 1080, false, 100, 5000, 5000),
            [0, 112, 1200, 675]
        );
        assert_eq!(
            fit(1200, 900, 1920, 1080, false, 100, 5000, 0),
            [0, 0, 1200, 675]
        );
        assert_eq!(
            fit(1200, 900, 1920, 1080, false, 100, 5000, 10000),
            [0, 225, 1200, 675]
        );

        // Stretch fills display at 100%, shrinks at < 100%
        assert_eq!(
            fit(1200, 900, 1920, 1080, true, 100, 5000, 5000),
            [0, 0, 1200, 900]
        );
        assert_eq!(
            fit(1200, 900, 1920, 1080, true, 50, 5000, 5000),
            [300, 225, 600, 450]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, true, 75, 0, 10000),
            [0, 270, 1800, 810]
        );

        // Size percentages: 0, 40, 50, 75, 80, 100, 120
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 0, 5000, 5000),
            [240, 0, 1920, 1080]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 40, 5000, 5000),
            [720, 270, 960, 540]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 50, 5000, 5000),
            [720, 270, 960, 540]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 75, 5000, 5000),
            [480, 135, 1440, 810]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 80, 5000, 5000),
            [432, 108, 1536, 864]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 80, 5000, 0),
            [432, 0, 1536, 864]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 80, 10000, 10000),
            [864, 216, 1536, 864]
        );
        assert_eq!(
            fit(2400, 1080, 1920, 1080, false, 120, 5000, 5000),
            [240, 0, 1920, 1080]
        );
    }

    #[test]
    fn fit_rect_degenerate_crop_and_null_out() {
        let r0 = fit(1920, 1080, 0, 0, false, 100, 5000, 5000);
        assert!(r0[2] >= 1 && r0[2] <= 1920);
        assert!(r0[3] >= 1 && r0[3] <= 1080);
        assert_eq!(r0, [420, 0, 1080, 1080]);

        let r_neg = fit(1920, 1080, -16, -9, false, 100, 5000, 5000);
        assert_eq!(r_neg, [420, 0, 1080, 1080]);

        // Zero-sized display clamps output dimensions to at least 1x1.
        let r_zero_disp = fit(0, 0, 1920, 1080, false, 100, 5000, 5000);
        assert_eq!(r_zero_disp[2], 1);
        assert_eq!(r_zero_disp[3], 1);

        // SAFETY: null output pointer is explicitly ignored.
        unsafe {
            pn_sched_fit_rect(
                2400,
                1080,
                1920,
                1080,
                false,
                100,
                5000,
                5000,
                core::ptr::null_mut(),
            );
        }
    }

    #[test]
    #[ignore]
    fn print_fit_grid() {
        let views = [
            (2400, 1080),
            (1920, 1080),
            (1200, 900),
            (2208, 1840),
            (1080, 2400),
        ];
        let sizes = [100, 95, 80, 50, 10, 0];
        let places = [0, 5000, 10000];
        for &(ew, eh) in &views {
            for st in 0..=1 {
                for &sz in &sizes {
                    for &p in &places {
                        let r = fit(ew, eh, 1920, 1080, st != 0, sz, p, p);
                        println!(
                            "GRID {ew} {eh} {st} {sz} {p} {} {} {} {}",
                            r[0], r[1], r[2], r[3]
                        );
                    }
                }
            }
        }
    }
}
