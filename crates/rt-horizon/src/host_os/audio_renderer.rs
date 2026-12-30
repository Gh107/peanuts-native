// SPDX-License-Identifier: GPL-3.0-only
// How the SDK's renderer is run and what each game needed of it are from igawa6's C implementation in engine/host/hle_audren.c.
//! nn::audio's AudioRenderer, in-process: the complete renderer the game's SDK ships with, no mixer of our own.
//!
//! Newer SDKs link the renderer's server side (nn::audio::server: InfoUpdater, CommandGenerator, …) and the CPU version of the DSP's
//! command processing (nn::audio::dsp::CommandListProcessor: ADPCM / PCM decoding, resampling, mixing, reverb, delay, biquad, limiter,
//! compressor, …) into the application, for the "CPU rendering + manual execution" mode (AudioRendererParameter +0x2c renderingDevice = 1
//! CPU, +0x30 executionMode = 1 manual). In this mode OpenAudioRenderer goes through the in-process DFC manager
//! (CreateAudioRendererManagerByDfc), RequestUpdate is parsed in-process, and rendering happens on the CPU of whichever thread calls
//! nn::audio::ExecuteAudioRendererRendering, which then signals the renderer event (the renderer's own: [`Events`]).
//!
//! A game can open more than one renderer, as on Horizon (Mario & Luigi: Brothership: one at 48 kHz and Unreal's mixer at 32 kHz): each gets
//! its own [`Renderer`], PCM blocks, render thread and output, and the sound card mixes them. The host does three things:
//!
//! 1. Takes over GetAudioRendererWorkBufferSize and OpenAudioRenderer: keeps the DSP service's work buffer requirement, then runs the SDK's
//!    CPU + manual renderer. The local SDK uses a different command format whose storage can exceed the service's budget; that storage is
//!    the host's. Explicit CPU renderers keep the SDK's contract.
//! 2. A render thread (a guest thread started by the host) renders one frame whenever the output hands back a 5 ms buffer, so the pace
//!    follows the sound card's clock ([`render_thread`]).
//! 3. Takes over AudioRendererImpl::ExecuteAudioRendererRendering (reached through the PLT): generates commands and runs
//!    CommandListProcessor as the original does, then finds the DeviceSink command in the list (a no-op for the CPU processor) and clamps
//!    its input mix buffers (int32 holding a 16-bit range) to 16-bit stereo for the AudioOut (`audio_out.rs`).
//!
//! The command list's format, the work buffer's size and the effect count are read by [`crate::audren`], the mix is
//! [`crate::audren_mix`]'s, and what an update does next is `rt-scheduler`'s rule. An SDK with no renderer of its own (SDK 1.3.1: only the
//! IPC client) keeps its client, whose requests reach `audren_service.rs`.
//!
//! The locks, in the order they nest: the render lock ([`RenderLock`]), then the SDK's update lock; [`SLOTS`], [`EVENTS`] and a renderer's
//! `queue_lock` are taken alone.

mod sdk;
#[cfg(test)]
mod tests;

use super::audio_out::{
    Block, append, depth, dm_pcmout_close, dm_pcmout_open, dm_pcmout_start, dm_pcmout_wait,
    take_released, write_name,
};
use super::native::{
    AUDIO_NICE, HostCondition, HostGuard, HostMutex, HostWork, call_site, realtime_in,
};
use super::sched::{
    DEPTH_MAX, GapReport, GapStats, RENDER_STEP_NS, UpdateInput, UpdateStep, pn_audio_follow,
    pn_sched_audio_deadline, pn_sched_audio_gap_appended, pn_sched_audio_gap_lock_wait,
    pn_sched_audio_gap_report, pn_sched_audio_update_boost, pn_sched_audio_update_step,
    pn_sched_audio_update_unboost,
};
use super::{from_call_site, takeovers};
use crate::audren::*;
use crate::audren_mix::{PN_AUDREN_BAD_RATE, PN_AUDREN_FRAME_MAX, PnAudrenMixer, pn_hz_audren_mix};
use rt_config::env_store;
use rt_config::log::{Hex, log};
use sdk::sdk;
use std::cell::{Cell, UnsafeCell};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::Once;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};

unsafe extern "C" {
    // hle_thread.c
    fn dm_guest_thread_spawn(
        run: unsafe extern "C" fn(*mut c_void),
        argument: *mut c_void,
        priority: c_int,
        stack: usize,
    ) -> *mut c_void;
    fn dm_guest_thread_join(thread: *mut c_void);
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_clear_system_event(event: *mut c_void);
    safe fn hle_dup_readable_handle(handle: u32) -> u32;
    // sf.rs, guest_clock.rs, objmap.rs
    safe fn dm_audren_served() -> c_int;
    safe fn now_ns() -> u64;
    safe fn objmap_put(guest: *const c_void, host: *mut c_void);
    safe fn objmap_del(guest: *const c_void) -> *mut c_void;
}

const RES_OK: u32 = 0;
const RES_FAIL: u32 = 0x2a2;
/// What the SDK's manual render answers for a renderer that is not a manual CPU one.
const NOT_MANUAL: u32 = 0x40299;

/// The bytes of the game's AudioRendererParameter copied before two fields are changed. SDK 16's has 0x38 bytes; SDK 8's (Link's Awakening)
/// has one more word, its revision at +0x38: copying only 0x38 left the revision uninitialized and the SDK rejected it
/// (CheckValidRevision, Result 0x499). The SDK reads only its own size of the copy.
const PARAMETER: usize = 0x40;
const DEVICE: usize = 0x2c;
const MODE: usize = 0x30;
const WORK_PAGE: usize = 0x1000;

/// The renderers that can be open at once.
const MOST: usize = 4;
/// The catch-up frames that wait to be played.
const CATCH_UPS: usize = 4;
/// The samples of a frame at 48 kHz.
const FRAME: usize = 240;

type Samples = [[i16; 2]; PN_AUDREN_FRAME_MAX];
const SILENCE: Samples = [[0; 2]; PN_AUDREN_FRAME_MAX];

/// What the render lock guards of a renderer.
struct Rendered {
    /// The latest frame.
    frame: Samples,
    frame_len: usize,
    catch_up: [Samples; CATCH_UPS],
    catch_up_len: [usize; CATCH_UPS],
    /// Its downmix, and what the 32 kHz upsampler keeps between frames.
    mixer: PnAudrenMixer,
    sink_logged: bool,
}

impl Rendered {
    const NEW: Self = Self {
        frame: SILENCE,
        frame_len: 0,
        catch_up: [SILENCE; CATCH_UPS],
        catch_up_len: [0; CATCH_UPS],
        mixer: PnAudrenMixer {
            samples: [[0; 2]; 1039],
            pos: 0,
        },
        sink_logged: false,
    };
}

/// One renderer's state. There used to be one for all: a second renderer got no render thread, its updates rendered catch-up frames into the
/// first one's output queue, about 10 % of its frames (Mario & Luigi: Brothership), and its own frames were never rendered otherwise.
struct Renderer {
    /// AudioRendererHandle: the renderer object (null: a free slot) and the client state. Changed under [`SLOTS`].
    handle: [AtomicPtr<c_void>; 2],
    /// Its AudioRenderSystem, from its first render or update on. Changed under [`SLOTS`].
    system: AtomicPtr<u8>,
    open: AtomicBool,
    /// The render thread: Close joins it before the SDK tears the renderer down.
    thread: AtomicPtr<c_void>,
    frames: AtomicU64,
    loud: AtomicU64,
    updates: AtomicU64,
    renders: AtomicU64,
    catch_ups: AtomicU64,
    /// The render count at the last update, once there was one.
    rendered_before: AtomicU64,
    updated: AtomicBool,
    /// The effect count it was opened with, -1 when the parameter's layout is not known; whether its updates are held ([`Self::holds`]).
    effects: AtomicI32,
    /// The catch-up frames queued for the render thread.
    head: AtomicU32,
    tail: AtomicU32,
    /// The render thread signals each frame it takes off the queue, and each render.
    queue_lock: HostMutex<()>,
    queue_moved: HostCondition,
    rendered: UnsafeCell<Rendered>,
    /// The render thread's blocks its output plays from: AudioOut queues only the pointer and copies the samples when the sound card asks.
    /// [`depth`] says how many are in flight. Android's AAudio stream without a fast track releases a 20 ms burst (four blocks at once), so
    /// more than one burst must be queued for the clock-paced renders to run ahead of the output.
    blocks: UnsafeCell<[Samples; DEPTH_MAX]>,
}
// SAFETY: `rendered` is used under the render lock, `blocks` by the render thread and, while queued, its output.
unsafe impl Sync for Renderer {}

static RENDERERS: [Renderer; MOST] = [const { Renderer::new() }; MOST];

/// The renderers' handles and systems, and the ones whose system is not known yet, which their first render names.
static SLOTS: HostMutex<()> = HostMutex::new(());
/// A renderer's system became known, or a renderer closed.
static NAMED: HostCondition = HostCondition::new();

thread_local! {
    /// The renderer this render thread drives.
    static DRIVEN: Cell<Option<&'static Renderer>> = const { Cell::new(None) };
    /// SDK 17.5.3's event form opens the renderer by calling the form without one through the PLT (sdk+0x1e489c, ROMANCE OF THE THREE
    /// KINGDOMS 8 REMAKE), which the loader binds to the hook below: the inner call started the render thread before the event form had
    /// made its event, and the outer call then logged a second renderer. The inner call goes straight to the SDK.
    static OPENING: Cell<bool> = const { Cell::new(false) };
}

// ---------- The render lock ----------

/// What the render lock guards for all renderers: the header layout is worked out once from whichever list comes first.
struct Shared {
    lists: PnAudrenLists,
    looked: bool,
    frame: PnAudrenFrame,
    malformed: bool,
    skipped: bool,
    bad_rate: bool,
    /// Render times of the last frames (the budget is 5 ms a frame).
    time_sum: u64,
    time_max: u64,
    timed: u64,
}

/// The render lock. The render thread holds it from its choice (a queued catch-up frame, or a render of its own) through the render, an
/// update from its catch-up render through queuing it, so the two never cross. The thread used to decide on an empty queue, wait for the
/// catch-up render in progress, and append its own, later, frame first: two 5 ms blocks swapped, a click. One lock over all renderers: a
/// frame takes hundredths of a millisecond.
///
/// It is recursive: the render thread holds it through the SDK's ExecuteAudioRendererRendering, which comes back to [`render_once`].
struct RenderLock {
    raw: UnsafeCell<libc::pthread_mutex_t>,
    once: Once,
    shared: UnsafeCell<Shared>,
}
// SAFETY: `shared` is used under the lock, by the innermost holder alone.
unsafe impl Sync for RenderLock {}

static RENDER: RenderLock = RenderLock {
    raw: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
    once: Once::new(),
    shared: UnsafeCell::new(Shared {
        // SAFETY: zeros are lists not seen yet and a frame of nothing.
        lists: unsafe { std::mem::zeroed() },
        looked: false,
        frame: unsafe { std::mem::zeroed() },
        malformed: false,
        skipped: false,
        bad_rate: false,
        time_sum: 0,
        time_max: 0,
        timed: 0,
    }),
};

struct RenderGuard;

impl RenderLock {
    /// A guest thread that waits for it counts as blocked: the render thread holds it through the SDK's signal of the game's renderer event,
    /// the signal wakes the game's sound thread (a higher priority on the same core), and the wake handoff waits until that thread blocks.
    /// The sound thread's update then waited for this lock for its catch-up render, a wait the host counted as running: neither side ever
    /// went on, the renderer stopped for good and the game's cutscene clock with it (Metroid Dread, the game's 45,692nd render).
    fn lock(&self) -> RenderGuard {
        self.once.call_once(|| {
            // SAFETY: nobody has the lock yet.
            unsafe {
                let mut kind = std::mem::zeroed();
                libc::pthread_mutexattr_init(&mut kind);
                libc::pthread_mutexattr_settype(&mut kind, libc::PTHREAD_MUTEX_RECURSIVE);
                libc::pthread_mutex_init(self.raw.get(), &kind);
                libc::pthread_mutexattr_destroy(&mut kind);
            }
        });
        // SAFETY: an initialized lock that stays in place.
        unsafe {
            if libc::pthread_mutex_trylock(self.raw.get()) != 0 {
                let _work = HostWork::enter();
                libc::pthread_mutex_lock(self.raw.get());
            }
        }
        RenderGuard
    }
}

impl Drop for RenderGuard {
    fn drop(&mut self) {
        // SAFETY: this thread holds it.
        unsafe { libc::pthread_mutex_unlock(RENDER.raw.get()) };
    }
}

// ---------- The renderers ----------

impl Renderer {
    const fn new() -> Self {
        Self {
            handle: [const { AtomicPtr::new(null_mut()) }; 2],
            system: AtomicPtr::new(null_mut()),
            open: AtomicBool::new(false),
            thread: AtomicPtr::new(null_mut()),
            frames: AtomicU64::new(0),
            loud: AtomicU64::new(0),
            updates: AtomicU64::new(0),
            renders: AtomicU64::new(0),
            catch_ups: AtomicU64::new(0),
            rendered_before: AtomicU64::new(0),
            updated: AtomicBool::new(false),
            effects: AtomicI32::new(0),
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            queue_lock: HostMutex::new(()),
            queue_moved: HostCondition::new(),
            rendered: UnsafeCell::new(Rendered::NEW),
            blocks: UnsafeCell::new([SILENCE; DEPTH_MAX]),
        }
    }

    /// Makes a slot whose renderer is closed, and whose render thread has ended, a new renderer's.
    fn begin(&self, handle: [*mut c_void; 2], effects: i32) {
        for count in [
            &self.frames,
            &self.loud,
            &self.updates,
            &self.renders,
            &self.catch_ups,
            &self.rendered_before,
        ] {
            count.store(0, SeqCst);
        }
        self.updated.store(false, SeqCst);
        self.head.store(0, SeqCst);
        self.tail.store(0, SeqCst);
        self.system.store(null_mut(), SeqCst);
        // SAFETY: nothing renders for a closed renderer.
        unsafe {
            let rendered = &mut *self.rendered.get();
            rendered.frame_len = 0;
            rendered.mixer = Rendered::NEW.mixer;
            rendered.sink_logged = false;
        }
        self.effects.store(effects, SeqCst);
        self.handle[1].store(handle[1], SeqCst);
        self.handle[0].store(handle[0], SeqCst);
        self.open.store(true, SeqCst);
    }

    fn index(&'static self) -> usize {
        RENDERERS
            .iter()
            .position(|renderer| std::ptr::eq(renderer, self))
            .unwrap_or(MOST)
    }

    fn object(&self) -> *mut c_void {
        self.handle[0].load(SeqCst)
    }

    /// Whether the updates are held for a rendered frame ([`update`]): an effect flagged as new must be rendered once before the next update
    /// overwrites the flag, which only a renderer with effects has. Not held, Tomodachi Life: Living the Dream (17 effects) crashed on the
    /// render thread at its first frames, a null read in the SDK's command processing. `DM_AUDREN_WAIT` set (1 or 0, the way a held update
    /// gets its frame) holds every renderer.
    fn holds(&self) -> bool {
        env_store::audren_wait() >= 0 || self.effects.load(SeqCst) != 0
    }

    fn queued(&self) -> u32 {
        self.tail.load(SeqCst).wrapping_sub(self.head.load(SeqCst))
    }

    fn queue_has_moved(&self) {
        let _queue = self.queue_lock.lock();
        self.queue_moved.broadcast();
    }

    /// Waits at most `ms` milliseconds while the renderer is open and `waiting`, for what the render thread signals. That is not a thread
    /// running on its core ([`RenderLock::lock`]).
    fn wait_while(&self, ms: u32, waiting: impl Fn() -> bool) {
        let until = realtime_in(ms.into());
        let mut queue = self.queue_lock.lock();
        let _work = HostWork::enter();
        while self.open.load(SeqCst) && waiting() {
            if !self.queue_moved.wait_until(&mut queue, &until) {
                break;
            }
        }
    }
}

/// The renderer an AudioRenderSystem belongs to, for the SDK's calls that name only that, and how many open renderers have no known system.
/// A system not seen yet belongs to the one open renderer whose system is not known: the render thread names its system at its first render,
/// right after the open, and a game's first updates can come before that (two updates 0.04 ms apart at start-up).
fn renderer_of(system: *mut u8, _slots: &HostGuard<'_, ()>) -> (Option<&'static Renderer>, usize) {
    let (mut last, mut unknown) = (None, 0);
    for renderer in &RENDERERS {
        let theirs = renderer.system.load(SeqCst);
        if theirs == system {
            return (Some(renderer), unknown);
        }
        if theirs.is_null() && !renderer.object().is_null() {
            last = Some(renderer);
            unknown += 1;
        }
    }
    let only = last.filter(|_| unknown == 1);
    if let Some(renderer) = only {
        renderer.system.store(system, SeqCst);
    }
    (only, unknown)
}

/// An update's renderer. While two or more open renderers have no system known yet, one of them held, it waits (at most 15 ms) for their
/// render threads' first renders to name theirs. It used to go to the SDK unheld, so a renderer with effects that took two updates before
/// its first render lost an effect's initialization, the crash the hold is there for. Still unknown after the wait: unheld.
fn renderer_of_update(system: *mut u8) -> Option<&'static Renderer> {
    let mut slots = SLOTS.lock();
    let (mut found, mut unknown) = renderer_of(system, &slots);
    // renderers without effects only: nothing to wait for
    let held = || {
        RENDERERS.iter().any(|renderer| {
            !renderer.object().is_null()
                && renderer.system.load(SeqCst).is_null()
                && renderer.holds()
        })
    };
    if found.is_none() && unknown > 1 && held() {
        let until = realtime_in(15);
        let work = HostWork::enter();
        while found.is_none() && unknown > 1 && NAMED.wait_until(&mut slots, &until) {
            (found, unknown) = renderer_of(system, &slots);
        }
        drop(work);
        if found.is_none() {
            (found, unknown) = renderer_of(system, &slots);
        }
        if found.is_none() {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                log(format_args!(
                    "audren: an update of a renderer whose system is not known after 15 ms ({unknown} renderers without one): not held"
                ));
            }
        }
    }
    found
}

/// The render thread: one block per 5 ms by the clock, as the DSP's timer on Horizon. The output's releases only say how far ahead it may run
/// (queue full: it waits, so the sound card stays the master; the clock is 0.5 % fast so that it does). Android's AAudio without a fast track
/// releases four blocks at once, and a thread that followed the releases rendered four frames in 1.6 ms, then nothing for 18 ms: the renderer
/// event fired in bursts (one or two wakes for four frames), the game's updates between bursts rendered catch-up frames (Fire Emblem: Three
/// Houses: 550 per 2000) and the sound dragged.
unsafe extern "C" fn render_thread(renderer: *mut c_void) {
    type Execute = unsafe extern "C" fn(*mut c_void, *mut c_void);
    // SAFETY: one of `RENDERERS`.
    let me: &'static Renderer = unsafe { &*renderer.cast() };
    DRIVEN.set(Some(me));
    let execute = sdk!(
        c"_ZN2nn5audio29ExecuteAudioRendererRenderingENS0_19AudioRendererHandleE",
        Execute
    );
    let output = dm_pcmout_open(2);
    let samples = me.blocks.get().cast::<Samples>();
    let mut blocks: [Block; DEPTH_MAX] = std::array::from_fn(|i| Block {
        // SAFETY: the i-th block's samples.
        data: unsafe { samples.add(i) }.cast(),
        capacity: size_of::<Samples>() as u64,
        size: 0,
    });
    let first = blocks.as_mut_ptr();
    // SAFETY: the blocks above, here until the output is closed.
    let mut free: [*mut Block; DEPTH_MAX] = std::array::from_fn(|i| unsafe { first.add(i) });
    let mut free_len = DEPTH_MAX;
    dm_pcmout_start(output);
    // Every guest thread is started at the same priority, Android's THREAD_PRIORITY_DISPLAY (nice -4): fine for game logic, but this one has
    // a hard 5 ms deadline the system does not know of. On a Snapdragon 8 Gen 2 Thor under load (Fire Emblem: Three Houses' battle map, Animal
    // Crossing: New Horizons) its render time a frame grew well past its budget as a session went on (mean 0.3 → 1.3 ms, max to 15 ms) and
    // catch-up renders kept accumulating. So it takes the class of Android's own audio mixer threads.
    set_nice(AUDIO_NICE);
    let index = me.index();
    log(format_args!(
        "audren: render thread {index} started ({} buffers in flight, paced by the clock, held back by the output)",
        depth(output)
    ));
    let mut next = now_ns();
    // Where an output's underrun comes from (one line per 2000 frames): the longest gap between two blocks handed to the output (with the
    // default eight 5 ms blocks queued, a gap over ~35 ms leaves the sound card nothing to play), and how long this thread waited for the
    // render lock, which the game's catch-up renders hold too (its wait for the SDK's update lock is in `render_once`'s time).
    let mut gaps = GapStats::default();
    while me.open.load(SeqCst) {
        let mut held = false; // the output held the thread back
        let depth = depth(output);
        let in_flight = |free: usize| (DEPTH_MAX - free) as u32;
        while in_flight(free_len) >= depth {
            // it signals each release, so the thread sleeps until then (it used to poll every 1 ms)
            let block = take_released(output);
            if !block.is_null() {
                free[free_len] = block;
                free_len += 1;
                continue;
            }
            held = true;
            dm_pcmout_wait(output, 10);
            if !me.open.load(SeqCst) {
                break;
            }
        }
        if in_flight(free_len) >= depth {
            break;
        }
        let now = now_ns();
        next = pn_sched_audio_deadline(next, now, depth, held);
        if next > now {
            let time = libc::timespec {
                tv_sec: 0,
                tv_nsec: (next - now) as _,
            };
            // SAFETY: reads the time.
            unsafe { libc::nanosleep(&time, null_mut()) };
        }
        next += RENDER_STEP_NS;

        let before = now_ns();
        let rendering = RENDER.lock();
        pn_sched_audio_gap_lock_wait(&mut gaps, now_ns().wrapping_sub(before));
        let head = me.head.load(SeqCst);
        // queued catch-up output plays first
        let caught_up = head != me.tail.load(SeqCst);
        // SAFETY: under the render lock, and no borrow of it is kept over the SDK's render, which writes the frame.
        let (source, len) = unsafe {
            let rendered = me.rendered.get();
            if caught_up {
                let place = head as usize % CATCH_UPS;
                me.head.store(head.wrapping_add(1), SeqCst);
                (
                    (&raw const (*rendered).catch_up[place]),
                    (*rendered).catch_up_len[place],
                )
            } else {
                (*rendered).frame_len = 0;
                // the SDK: generate commands → CPU processing (`execute_impl` takes the output) → signal the renderer event
                execute(me.object(), me.handle[1].load(SeqCst));
                ((&raw const (*rendered).frame), (*rendered).frame_len)
            }
        };
        me.queue_has_moved(); // an update may wait for room, or for this render
        // The frame is copied out before the lock is released. Taking a frame off a full queue wakes the update that waits for room, and its
        // catch-up render goes into the slot just taken: copied after the unlock, the block played was that newer frame, the frame taken was
        // never played, and the newer one played again in its turn four blocks later. Fire Emblem: Three Houses keeps the queue full (one
        // update in four renders a catch-up frame): 16.6 % of its sounding 5 ms blocks were exact copies of the block four before, heard as
        // crackle; Animal Crossing: New Horizons the same.
        let n = if len == 0 { FRAME } else { len };
        free_len -= 1;
        let block = free[free_len];
        // SAFETY: a block of this thread's that is not queued, with room for a whole frame.
        let n = unsafe {
            let to = (*block).data.cast::<[i16; 2]>();
            if len == 0 {
                to.write_bytes(0, n);
            } else {
                to.copy_from_nonoverlapping(source.cast(), n);
            }
            // stretched to the game's pace (rt-scheduler audio_follow.rs); the clock paces the frames played
            let made = pn_audio_follow(
                index as c_int,
                to.cast(),
                n as c_int,
                PN_AUDREN_FRAME_MAX as c_int,
                now_ns(),
            );
            let more = (i64::from(made) - n as i64) * RENDER_STEP_NS as i64 / FRAME as i64;
            next = next.wrapping_add_signed(more);
            (*block).size = made as u64 * 4;
            made
        };
        drop(rendering);
        // SAFETY: the block stays until the output hands it back, or is closed.
        if n == 0 || unsafe { append(output, block) } == 0 {
            // nothing to play yet (the stretch fills its look-ahead), or no place in the queue
            free[free_len] = block;
            free_len += 1;
        } else {
            pn_sched_audio_gap_appended(&mut gaps, now_ns());
        }
        let mut report = GapReport::default();
        if n != 0 && pn_sched_audio_gap_report(&mut gaps, 2000, &mut report) {
            log(format_args!(
                "audren: renderer {index}: longest gap between blocks handed to the output {:.1} ms; render lock wait mean {:.2} ms / max {:.1} ms (last {} frames)",
                report.gap_max_ms, report.lock_mean_ms, report.lock_max_ms, report.frames
            ));
        }
    }
    // SAFETY: opened above; it has let go of the blocks when it returns.
    unsafe { dm_pcmout_close(output) };
    me.queue_has_moved(); // an update that waits for room sees that the renderer is closing
}

fn nice() -> c_int {
    // SAFETY: of the calling thread, for which it cannot fail.
    unsafe { libc::getpriority(libc::PRIO_PROCESS as _, 0) }
}

fn set_nice(nice: c_int) -> bool {
    // SAFETY: of the calling thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS as _, 0, nice) == 0 }
}

// ---------- Opening and closing ----------

/// The renderers' own events (the write end the service keeps on Horizon). Every SDK's DSP open keeps no pointer to the game's
/// SystemEventType: it stores null in the handle's event slot (SDK 3 sdk+0x17e004, SDK 12 sdk+0x4d2b4: handle[1]; SDK 18: *handle[1]) and
/// attaches the service's readable handle to the game's object. The CPU + manual open stores the object in that slot instead (SDK 3
/// sdk+0x17dffc, SDK 12 sdk+0x4d274), and ExecuteAudioRendererRendering signals it after every render, so the game's object had to outlive
/// the renderer, which Horizon never asks of it. LEGO Star Wars: The Skywalker Saga (SDK 12) passes one on its stack, Little Nightmares
/// (SDK 3) reuses its memory, and the render thread's first SignalSystemEvent aborted on a state byte (+0x28) that was no longer the
/// event's. The SDK gets one of these instead, alive until Close.
#[repr(C, align(16))]
struct EventMemory([u8; 0x80]);
struct Events {
    /// The renderer an event belongs to (`handle[0]`), null when it is free.
    owner: [*mut c_void; MOST],
    memory: [EventMemory; MOST],
}
// SAFETY: only compared, and used by the SDK.
unsafe impl Send for Events {}
static EVENTS: HostMutex<Events> = HostMutex::new(Events {
    owner: [null_mut(); MOST],
    memory: [const { EventMemory([0; 0x80]) }; MOST],
});
/// The owner of an event whose renderer is being opened.
const TAKEN: *mut c_void = std::ptr::without_provenance_mut(1);

impl Events {
    /// Null when all are in use.
    fn take(&mut self) -> *mut c_void {
        let Some(i) = self.owner.iter().position(|owner| owner.is_null()) else {
            return null_mut();
        };
        self.owner[i] = TAKEN;
        self.memory[i].0 = [0; 0x80];
        self.memory[i].0.as_mut_ptr().cast()
    }

    /// Gives `event` to a renderer; null frees it.
    fn give(&mut self, event: *mut c_void, owner: *mut c_void) {
        for (memory, slot) in self.memory.iter_mut().zip(&mut self.owner) {
            if memory.0.as_mut_ptr().cast() == event {
                *slot = owner;
            }
        }
    }

    fn of(&mut self, owner: *mut c_void) -> *mut c_void {
        match self.owner.iter().position(|&theirs| theirs == owner) {
            Some(i) => self.memory[i].0.as_mut_ptr().cast(),
            None => null_mut(),
        }
    }
}

type WorkSize = unsafe extern "C" fn(*const u8) -> usize;
type Open = unsafe extern "C" fn(*mut *mut c_void, *const u8, *mut c_void, usize) -> u32;
type OpenWithEvent =
    unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *const u8, *mut c_void, usize) -> u32;
type OnEvent = unsafe extern "C" fn(*mut c_void);

/// A word of an AudioRendererParameter.
///
/// # Safety
/// `parameter` has PARAMETER bytes.
unsafe fn word(parameter: *const u8, at: usize) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { parameter.add(at).cast::<i32>().read_unaligned() }
}

/// The game's parameter for CPU rendering and manual execution.
///
/// # Safety
/// As [`word`].
unsafe fn cpu_manual(parameter: *const u8) -> [u8; PARAMETER] {
    // SAFETY: the caller's contract.
    let mut copy = unsafe { parameter.cast::<[u8; PARAMETER]>().read() };
    for at in [DEVICE, MODE] {
        copy[at..at + 4].copy_from_slice(&1i32.to_ne_bytes());
    }
    copy
}

/// The host's storage for the SDK's command lists, aligned to a page.
struct WorkBuffer(std::alloc::Layout, *mut u8);

impl WorkBuffer {
    fn new(size: usize) -> Option<Self> {
        let layout = std::alloc::Layout::from_size_align(size, WORK_PAGE).ok()?;
        if size == 0 {
            return None;
        }
        // SAFETY: not of size 0.
        let memory = unsafe { std::alloc::alloc_zeroed(layout) };
        (!memory.is_null()).then_some(Self(layout, memory))
    }
}
impl Drop for WorkBuffer {
    fn drop(&mut self) {
        // SAFETY: allocated with it.
        unsafe { std::alloc::dealloc(self.1, self.0) };
    }
}

unsafe extern "C" fn work_size(parameter: *const u8) -> usize {
    let sdk = sdk!(
        c"_ZN2nn5audio30GetAudioRendererWorkBufferSizeERKNS0_22AudioRendererParameterE",
        WorkSize
    );
    // SAFETY: the game's parameter.
    unsafe {
        if dm_audren_served() != 0 {
            return sdk(parameter); // the SDK asks the host's service
        }
        let copy = cpu_manual(parameter);
        let local = sdk(copy.as_ptr());
        let service = if word(parameter, DEVICE) == 0 {
            pn_hz_audren_work_size(copy.as_ptr())
        } else {
            0
        };
        let guest = if service == 0 { local } else { service };
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            log(format_args!(
                "audren: work buffer guest {}, local CPU/manual renderer {}",
                Hex(guest as u64),
                Hex(local as u64)
            ));
        }
        guest
    }
}

/// Both OpenAudioRenderer forms: CPU rendering and manual execution, then the host's render thread. With the event the game waits on it, which
/// each render signals; without it the game paces its updates itself (Balatro: LÖVE's OpenAL Soft) and still needs the renderer to run every
/// 5 ms: the form without an event used to start no render thread, so only the game's updates rendered (catch-up frames, which nothing
/// played) and the game was silent.
///
/// # Safety
/// As the SDK's.
unsafe fn open(
    handle: *mut *mut c_void,
    event: *mut c_void,
    parameter: *const u8,
    mut work: *mut c_void,
    mut size: usize,
    from: *const c_void,
) -> u32 {
    let with_event = sdk!(
        c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleEPNS_2os11SystemEventERKNS0_22AudioRendererParameterEPvm",
        OpenWithEvent
    );
    let without = sdk!(
        c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleERKNS0_22AudioRendererParameterEPvm",
        Open
    );
    // SAFETY: the caller's contract, here and below.
    let call = |event: *mut c_void, parameter, work, size| unsafe {
        if event.is_null() {
            without(handle, parameter, work, size)
        } else {
            with_event(handle, event, parameter, work, size)
        }
    };
    if OPENING.get() {
        return unsafe { without(handle, parameter, work, size) };
    }
    if dm_audren_served() != 0 {
        return call(event, parameter, work, size); // the SDK's own open, through the host's service
    }
    let copy = unsafe { cpu_manual(parameter) };
    let word = |at| unsafe { word(parameter, at) };
    let for_dsp = word(DEVICE) == 0;
    log(format_args!(
        "audren: OpenAudioRenderer{} rate {} samples per frame {} mix buffers {} submixes {} voices {} sinks {} effects {} splitters {} (original device {} mode {} → CPU / manual) work buffer {work:p}+{}",
        if event.is_null() { " (no event)" } else { "" },
        word(0),
        word(4),
        word(8),
        word(0xc),
        word(0x10),
        word(0x14),
        word(0x18),
        word(0x24),
        word(DEVICE),
        word(MODE),
        Hex(size as u64)
    ));
    // The application's buffer follows the DSP service's contract; the local server's larger CPU command representation is a cost of the
    // host's. A caller's buffer that fits the SDK is kept, otherwise the host supplies the storage. The nested open receives it too.
    let mut owned = None;
    let paged = |n: usize| n % WORK_PAGE == 0;
    if for_dsp && !work.is_null() && paged(work.addr()) && size >= WORK_PAGE && paged(size) {
        let sizes = sdk!(
            c"_ZN2nn5audio30GetAudioRendererWorkBufferSizeERKNS0_22AudioRendererParameterE",
            WorkSize
        );
        let need = unsafe { sizes(copy.as_ptr()) };
        let service = unsafe { pn_hz_audren_work_size(copy.as_ptr()) };
        let guest_need = if service == 0 { need } else { service };
        if size < guest_need {
            log(format_args!(
                "[RED] audren: work buffer {} is smaller than the service requirement {}",
                Hex(size as u64),
                Hex(guest_need as u64)
            ));
            return RES_FAIL;
        }
        if need > size {
            let Some(buffer) = WorkBuffer::new(need) else {
                log(format_args!(
                    "[RED] audren: cannot allocate local renderer work buffer {}",
                    Hex(need as u64)
                ));
                return RES_FAIL;
            };
            (work, size) = (buffer.1.cast(), need);
            owned = Some(buffer);
            log(format_args!(
                "audren: host backs local renderer work buffer {work:p}+{}",
                Hex(size as u64)
            ));
        }
    }
    // A game that opens a CPU renderer itself gets the SDK's contract: the SDK keeps its event, as on Horizon.
    let mine = if event.is_null() || !for_dsp {
        null_mut()
    } else {
        EVENTS.lock().take()
    };
    if !event.is_null() && for_dsp && mine.is_null() {
        log(format_args!(
            "[RED] audren: all renderer events in use: the SDK keeps the game's event, which must then outlive the renderer"
        ));
    }
    OPENING.set(true);
    let given = if mine.is_null() { event } else { mine };
    let result = call(given, copy.as_ptr(), work, size);
    OPENING.set(false);
    if result != RES_OK {
        EVENTS.lock().give(mine, null_mut());
        log(format_args!(
            "[RED] audren: SDK OpenAudioRenderer failed {}",
            Hex(result.into())
        ));
        return result;
    }
    // SAFETY: the SDK just wrote it.
    let opened = unsafe { [handle.read(), handle.add(1).read()] };
    if let Some(buffer) = owned {
        // Close frees it, after the render thread and the SDK have finished with it
        objmap_put(opened[0], Box::into_raw(Box::new(buffer)).cast());
    }
    if !event.is_null() && for_dsp {
        // SAFETY: the game's event and the renderer's own.
        unsafe { attach_event(event, mine, opened[0]) };
    }
    let slots = SLOTS.lock();
    let free = RENDERERS.iter().find(|r| r.object().is_null());
    if let Some(renderer) = free {
        // SAFETY: the copy above.
        renderer.begin(opened, unsafe { pn_hz_audren_effects(copy.as_ptr()) });
    }
    drop(slots);
    log(format_args!(
        "audren: renderer {} opened from {}",
        free.map_or(-1, |renderer| renderer.index() as i32),
        call_site(from)
    ));
    let Some(renderer) = free else {
        log(format_args!(
            "[RED] audren: more than {MOST} renderers: this one is not rendered"
        ));
        return result;
    };
    log(format_args!(
        "audren: renderer {}: {} effects, its updates are {}",
        renderer.index(),
        renderer.effects.load(SeqCst),
        if renderer.holds() {
            "held for a rendered frame"
        } else {
            "not held"
        }
    ));
    let me = std::ptr::from_ref(renderer).cast_mut().cast();
    // SAFETY: Close joins the thread.
    let thread = unsafe { dm_guest_thread_spawn(render_thread, me, 9, 0x10000) };
    renderer.thread.store(thread, SeqCst);
    result
}

/// The renderer event as the service gives it. With the DSP service (what the game asked for) OpenAudioRenderer attaches the service's kernel
/// event (auto-clear, AttachReadableHandleToSystemEvent); with CPU + manual it creates a local one instead (CreateSystemEvent(ev, AutoClear,
/// false), SDK 4: sdk+0x190b6c). A signal of a local auto-clear event wakes only its highest-priority waiter, a kernel event every one (each
/// tries ResetSignal). Donkey Kong Country: Tropical Freeze waits on it from two threads: its audio thread (priority 29) every frame, and the
/// main thread while CAudioMemoryPool::Shutdown detaches a pool as a level loads (main+0x6fa8c); the audio thread took every wake and the
/// main thread waited for good. So the renderer's own event becomes a kernel event, and the game's object gets a copy of its readable handle,
/// managed by the game as the service's copied handle is: the game may destroy or reuse its object at any time, and the renderer never
/// touches it again.
///
/// # Safety
/// `event` is the game's SystemEvent; `mine` is null or the renderer's, which the SDK has just made.
unsafe fn attach_event(event: *mut c_void, mine: *mut c_void, renderer: *mut c_void) {
    let destroy = sdk!(
        c"_ZN2nn2os18DestroySystemEventEPNS0_15SystemEventTypeE",
        OnEvent
    );
    // SAFETY: the caller's contract.
    unsafe {
        if mine.is_null() {
            // no free renderer event: this needs the game's object to live
            destroy(event);
            hle_bind_system_event(event, 1);
            return;
        }
        let attach = sdk!(
            c"_ZN2nn2os33AttachReadableHandleToSystemEventEPNS0_15SystemEventTypeEjbNS0_14EventClearModeE",
            unsafe extern "C" fn(*mut c_void, u32, c_int, c_int)
        );
        let readable = sdk!(
            c"_ZN2nn2os30GetReadableHandleOfSystemEventEPKNS0_15SystemEventTypeE",
            unsafe extern "C" fn(*const c_void) -> u32
        );
        destroy(mine);
        hle_bind_system_event(mine, 1);
        // managed (the game's DestroySystemEvent closes its copy), EventClearMode_AutoClear
        attach(event, hle_dup_readable_handle(readable(mine)), 1, 1);
    }
    EVENTS.lock().give(mine, renderer);
}

unsafe extern "C" fn open_with_event(
    handle: *mut *mut c_void,
    event: *mut c_void,
    parameter: *const u8,
    work: *mut c_void,
    size: usize,
    from: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    unsafe { open(handle, event, parameter, work, size, from) }
}

unsafe extern "C" fn open_without_event(
    handle: *mut *mut c_void,
    parameter: *const u8,
    work: *mut c_void,
    size: usize,
    from: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    unsafe { open(handle, null_mut(), parameter, work, size, from) }
}

/// Joins the render thread first (it checks `open` every round, and at most every 10 ms while it waits for the output): it may be inside the
/// SDK's render, which uses the renderer the SDK is about to free. A fixed 20 ms sleep used to stand in for this, and a renderer reopened
/// inside that window ran a second thread over the first one's blocks. The slot is free again once the SDK has closed the renderer.
unsafe extern "C" fn close(object: *mut c_void, state: *mut c_void) {
    let sdk = sdk!(
        c"_ZN2nn5audio18CloseAudioRendererENS0_19AudioRendererHandleE",
        unsafe extern "C" fn(*mut c_void, *mut c_void)
    );
    let renderer = RENDERERS.iter().find(|r| r.object() == object);
    if let Some(renderer) = renderer {
        let thread = renderer.thread.load(SeqCst);
        if !thread.is_null() {
            renderer.open.store(false, SeqCst);
            // SAFETY: of `open`, joined once.
            unsafe { dm_guest_thread_join(thread) };
            renderer.thread.store(null_mut(), SeqCst);
        }
    }
    let owned = objmap_del(object).cast::<WorkBuffer>();
    let event = EVENTS.lock().of(object);
    // SAFETY: the game's renderer; the work buffer is not used after it.
    unsafe {
        sdk(object, state);
        if !owned.is_null() {
            drop(Box::from_raw(owned));
        }
    }
    if let Some(renderer) = renderer {
        let _slots = SLOTS.lock();
        renderer.handle[0].store(null_mut(), SeqCst);
        renderer.system.store(null_mut(), SeqCst);
        NAMED.broadcast();
    }
    if !event.is_null() {
        // The SDK's Close does not touch the event (SDK 3 to 18); destroying it closes the renderer's ends, and the game's copied read end
        // stays the game's.
        let destroy = sdk!(
            c"_ZN2nn2os18DestroySystemEventEPNS0_15SystemEventTypeE",
            OnEvent
        );
        // SAFETY: the renderer's own event.
        unsafe { destroy(event) };
        EVENTS.lock().give(event, null_mut());
    }
}

// ---------- Rendering ----------

/// A renderer at 32 kHz (DRAGON QUEST VII Reimagined: 160 samples per 5 ms frame) has its DeviceSink upsampled to the output's 48 kHz by the
/// SDK's upsampler, which AudioRenderSystem::SetUpRenderResourceSet allocates only for the DSP (SDK 19: sdk+0x21eb6c). With CPU rendering
/// there is no UpsamplerManager, and the sink's command generation (GenerateSinkCommands, sdk+0x225a80) called Allocate on null and crashed in
/// its mutex. Here a null manager has no upsampler (the generator then skips the upsample command, sdk+0x225b40), and the host upsamples the
/// stereo downmix 3:2 itself ([`crate::audren_mix`]).
unsafe extern "C" fn allocate_upsampler(manager: *mut c_void) -> *mut c_void {
    let sdk = sdk!(
        c"_ZN2nn5audio6server16UpsamplerManager8AllocateEv",
        unsafe extern "C" fn(*mut c_void) -> *mut c_void
    );
    if manager.is_null() {
        return null_mut();
    }
    // SAFETY: the SDK's manager.
    unsafe { sdk(manager) }
}

/// Takes the output of a command list that was just processed into `out`; the samples made, 0 for none.
///
/// # Safety
/// Under the render lock; `list` is the list, and `out` has room for a frame.
unsafe fn capture(
    renderer: &'static Renderer,
    shared: &mut Shared,
    list: sdk::Span,
    out: *mut Samples,
) -> usize {
    let (lists, frame) = (&mut shared.lists, &mut shared.frame);
    // SAFETY: the generated list.
    let seen = unsafe { pn_hz_audren_list(lists, list.start, list.len, frame) };
    let saw = |flag: u32| seen & flag != 0;
    if saw(PN_AUDREN_HEADER_SDK6) {
        log(format_args!(
            "audren: command headers in the SDK 6 layout (+4 size, +6 command ID, +0x10 enabled), DeviceSink is ID 0x10"
        ));
    }
    if saw(PN_AUDREN_HEADER_SDK21) {
        log(format_args!(
            "audren: command headers in the SDK 21 layout (no magic: +0 enabled, +1 command ID, +2 size), DeviceSink 0x140 bytes"
        ));
    }
    if saw(PN_AUDREN_WALKS_IN_NONE | PN_AUDREN_WALKS_IN_SEVERAL) && !shared.skipped {
        shared.skipped = true;
        let walks = if saw(PN_AUDREN_WALKS_IN_NONE) {
            "no"
        } else {
            "more than one"
        };
        log(format_args!(
            "audren: command list {} commands long walks in {walks} header layout (generated before the first update?): silent frame, the layout is taken from a later list",
            frame.commands
        ));
    }
    if saw(PN_AUDREN_MALFORMED) && !shared.malformed {
        shared.malformed = true;
        log(format_args!(
            "[RED] audren: command {} in the command list is malformed (offset {}, list {} bytes)",
            lists.bad_command,
            Hex(lists.bad_offset as u64),
            Hex(list.len as u64)
        ));
    }
    let id = |id: i32| Hex(u64::from(id as u32));
    if saw(PN_AUDREN_COUNTED) {
        // SAFETY: a C string the list's reader wrote.
        let ids = unsafe { CStr::from_ptr(lists.ids.as_ptr()) }.to_string_lossy();
        log(format_args!(
            "audren: first-frame commands {}, by command ID: {ids}",
            frame.commands
        ));
    }
    if saw(PN_AUDREN_SINK_BY_SIZE) {
        log(format_args!(
            "audren: no command with ID {} in the command list; the only 0x148-byte command is ID {}, taking it as DeviceSink",
            id(lists.sink_was),
            id(lists.sink_id)
        ));
    }
    if saw(PN_AUDREN_SINK_SDK4) {
        let (size, sdk) = if lists.sink5 { (0x138, 5) } else { (0x130, 4) };
        log(format_args!(
            "audren: no command with ID {} in the command list; the only {size:#x}-byte command is ID {}, taking it as the SDK {sdk} DeviceSink",
            id(lists.sink_was),
            id(lists.sink_id)
        ));
    }
    if saw(PN_AUDREN_NO_SINK) {
        log(format_args!(
            "[RED] audren: no DeviceSink (ID {}) in the command list, {} commands of {} bytes: no sound until a list has one",
            id(lists.sink_was),
            lists.sink_sized,
            id(lists.sink_size)
        ));
    }
    if !saw(PN_AUDREN_SINK) {
        return 0;
    }
    // SAFETY: the renderer's state under the render lock; its outer holder keeps no borrow of it. (`out` lies in it too.)
    let (mixer, sink_logged) = unsafe {
        let rendered = renderer.rendered.get();
        (
            &mut (*rendered).mixer,
            std::mem::replace(&mut (*rendered).sink_logged, true),
        )
    };
    if !sink_logged {
        let input = |i: usize| {
            if frame.inputs as usize > i {
                frame.input[i]
            } else {
                -1
            }
        };
        log(format_args!(
            "audren: DeviceSink inputs {} ({} {} …) rate {} samples per frame {} mix buffer {:p} upsample buffer {:p}{}",
            frame.inputs,
            input(0),
            input(1),
            frame.rate,
            frame.samples,
            frame.mix,
            frame.upsampled,
            if frame.rate == 32000 {
                " (32 kHz: resampled to 48 kHz on the host)"
            } else {
                ""
            }
        ));
    }
    let mut loud = false;
    // SAFETY: the frame's mix buffers, which only a render writes; `out` is not the mixer's.
    let made = unsafe { pn_hz_audren_mix(mixer, frame, out.cast(), &mut loud) };
    if made == PN_AUDREN_BAD_RATE && !shared.bad_rate {
        shared.bad_rate = true;
        log(format_args!(
            "[RED] audren: renderer sample rate {} (the SDK takes 32000 or 48000): no sound",
            frame.rate
        ));
    }
    if made < 0 {
        return 0;
    }
    let frames = renderer.frames.fetch_add(1, SeqCst) + 1;
    if loud {
        renderer.loud.fetch_add(1, SeqCst);
    }
    if frames == 200 || frames % 12000 == 0 {
        log(format_args!(
            "audren: renderer {} rendered {frames} frames, {} of them not silent",
            renderer.index(),
            renderer.loud.load(SeqCst)
        ));
    }
    made as usize
}

/// Renders one frame: generates the commands, processes them on the CPU, and takes the output into `out` when that is not null. All of it
/// under the render lock: the render thread and a queued catch-up hold it already, a game that renders by itself does not.
///
/// # Safety
/// `system` is the renderer's; `out` is null, or has room for a frame and `len` for its length.
unsafe fn render_once(
    renderer: &'static Renderer,
    system: *mut u8,
    out: *mut Samples,
    len: *mut usize,
) -> u32 {
    let _rendering = RENDER.lock();
    // SAFETY: under the lock; no outer holder keeps a borrow of it. The caller's contract for the rest.
    unsafe {
        let shared = RENDER.shared.get();
        let sdk = sdk::Renderer::get();
        // Set before the first list, which then corrects it: set again after it, it muted the game for good (SDK 8 and before).
        if !(*shared).looked {
            (*shared).looked = true;
            (*shared).lists.sink_id = sdk.sink_id();
        }
        if !sdk.is_manual(system) {
            return NOT_MANUAL;
        }
        let begin = now_ns();
        let list = sdk.generate(system);
        renderer.renders.fetch_add(1, SeqCst);
        sdk.process(list);
        let shared = &mut *shared;
        if !out.is_null() {
            *len = capture(renderer, shared, list, out);
        }
        let time = now_ns().wrapping_sub(begin);
        shared.time_sum += time;
        shared.time_max = shared.time_max.max(time);
        shared.timed += 1;
        if shared.timed == 2000 {
            log(format_args!(
                "audren: render time mean {:.2} ms / max {:.2} ms (5 ms budget per frame, last 2000 frames); catch-up renders so far {}",
                (shared.time_sum / 2000) as f64 / 1e6,
                shared.time_max as f64 / 1e6,
                renderer.catch_ups.load(SeqCst)
            ));
            (shared.time_sum, shared.time_max, shared.timed) = (0, 0, 0);
        }
    }
    RES_OK
}

/// A render from the host's render thread names the thread's renderer and its system; a game that executes its own CPU renderer renders into
/// that renderer's frame, which nothing plays.
unsafe fn execute(system: *mut u8) -> u32 {
    let mut renderer = DRIVEN.get();
    if let Some(mine) = renderer
        && mine.system.load(SeqCst).is_null()
    {
        let _slots = SLOTS.lock();
        mine.system.store(system, SeqCst);
        NAMED.broadcast(); // an update may wait for it
    }
    if renderer.is_none() {
        renderer = renderer_of(system, &SLOTS.lock()).0;
    }
    let Some(renderer) = renderer else {
        log(format_args!(
            "[RED] audren: a render of a renderer the host did not open"
        ));
        return RES_FAIL;
    };
    // SAFETY: the renderer's own frame, under the lock that the render takes.
    unsafe {
        let rendered = renderer.rendered.get();
        render_once(
            renderer,
            system,
            &raw mut (*rendered).frame,
            &raw mut (*rendered).frame_len,
        )
    }
}

unsafe extern "C" fn execute_impl(renderer: *mut u8) -> u32 {
    // SAFETY: the SDK's AudioRendererImpl.
    unsafe { execute(renderer.add(sdk::system_in_impl())) }
}

/// SDK 20 (The Legend of Zelda: Breath of the Wild 1.9.0): the public ExecuteAudioRendererRendering (sdk+0x221e90) calls the
/// AudioRendererImpl version through the vtable (sdk+0x22ca88, just x0 += 0x60 and a jump through the PLT to here), so the hook above is
/// never reached. The original generates commands here without the update lock; with the render thread on it and the game thread's
/// RequestUpdate rendering catch-up frames, both sides wrote the same command buffer at once and CommandListProcessor::Process sometimes read
/// a half-written command list and crashed (once at 60 s and once at 134 s in the shrine).
unsafe extern "C" fn execute_system(system: *mut u8) -> u32 {
    // SAFETY: the SDK's AudioRenderSystem.
    unsafe { execute(system) }
}

type Update = unsafe extern "C" fn(
    *mut u8,
    *mut c_void,
    usize,
    *mut c_void,
    usize,
    *const c_void,
    usize,
) -> u32;

/// At least one rendered frame between two RequestUpdates.
///
/// An effect's "needs initialization" is set only by the update in which the game flags it as new (LightLimiterInfo::Update: isNew →
/// parameter status 0); the next update overwrites it with the game's value. If no commands were generated in between, the DSP never gets the
/// initialization and ApplyLightLimiterEffect later reads a null pointer. The real renderer makes a frame every 5 ms on its own and the game
/// waits on the renderer event, so normally it is one update a frame; but at start-up the game updates twice in a row (0.04 ms apart), and a
/// sound card opens slowly and the first frame comes late.
///
/// So an update with nothing rendered since the one before first waits for the render thread's next frame (at most 15 ms; `DM_AUDREN_WAIT=0`:
/// no wait), and renders a catch-up frame on this thread only when none came; its output is queued and played by the render thread in place
/// of its next render. The console's renderer runs by its own 5 ms timer whatever the game does, so a sound thread that wakes late and updates
/// twice in a row moves nothing there; a catch-up frame here ran the voices 5 ms ahead of the clock each time. Fire Emblem: Three Houses
/// streams its music through a voice's four 5 ms wave buffers and refills them by the clock: one update in four rendered a catch-up frame, the
/// voice reached buffers not refilled yet, and a quarter of the sounding blocks were exact copies of the block 20 ms before.
///
/// Catch-up frames keep real time: when the queue is full the update waits for the render thread to play one (at most 50 ms). Square Enix's
/// sound driver (DRAGON QUEST XI S, SQEX::Sd::Driver::Core::CoreAudioOut, main+0x442c5c0) refills its voices in a loop: append a wave buffer,
/// RequestUpdate, take the next released buffer, and it waits on the renderer event only when none is released. Every update there renders a
/// catch-up frame, which releases the buffer just appended, so the loop never waits: discarding catch-up output when the queue was full ran
/// it at 11,000 updates a second on one core, the game's sound about 50 times faster than the output. A queued frame does not signal the
/// renderer event: the SDK signals it in each render, and a game woken by a queued frame updated with nothing rendered since, which rendered
/// the next catch-up frame, and so on (Big Brain Academy: Brain vs. Brain).
///
/// Only a renderer with effects is held ([`Renderer::holds`]): one without has none to initialize. Held, each update of a game that updates
/// many times a frame waited for the next frame, up to 5 ms each, and a game that updates under a lock its other threads take stalled them all
/// for that long. The rule is `rt-scheduler`'s; this waits and renders.
unsafe extern "C" fn update(
    system: *mut u8,
    out: *mut c_void,
    out_size: usize,
    performance: *mut c_void,
    performance_size: usize,
    input: *const c_void,
    input_size: usize,
) -> u32 {
    let sdk = sdk!(
        c"_ZN2nn5audio6server17AudioRenderSystem6UpdateEPvmS3_mPKvm",
        Update
    );
    // SAFETY: the game's.
    let sdk = || unsafe {
        sdk(
            system,
            out,
            out_size,
            performance,
            performance_size,
            input,
            input_size,
        )
    };
    let Some(renderer) = renderer_of_update(system) else {
        return sdk(); // two renderers just opened, neither has rendered within 15 ms
    };
    // Priority inheritance by hand (`DM_AUDREN_BOOST=1`, off by default): this update holds what the render thread waits for, the render lock
    // through a catch-up render and the SDK's update lock through the SDK's Update. At the game's nice -4 on a throttled core the game's other
    // threads preempted it there, and the render thread with it: the sound card ran dry (a game throttled below 30 fps: 177 of its 184
    // underruns in those stretches). So it runs at the render thread's priority until the update returns.
    let boost = env_store::audren_boost();
    let nice_before = if boost { nice() } else { 0 };
    let raised = pn_sched_audio_update_boost(boost, true, nice_before);
    let raised = raised != -1000 && {
        if !set_nice(raised) {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                log(format_args!(
                    "[RED] audren: the update boost failed (errno {})",
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
                ));
            }
        }
        true
    };
    let count = renderer.updates.fetch_add(1, SeqCst) + 1;
    let mut rendered = renderer.renders.load(SeqCst);
    let updated = renderer.updated.load(SeqCst);
    let before = renderer.rendered_before.load(SeqCst);
    let mut step = UpdateInput {
        effects: renderer.effects.load(SeqCst),
        wait_env: env_store::audren_wait(),
        updated,
        nothing_rendered_since: rendered == before,
        queue_len: renderer.queued(),
        queue_cap: CATCH_UPS as u32,
        ..UpdateInput::default()
    };
    // a wait for a frame, one for room and a catch-up at most
    for _ in 0..3 {
        match pn_sched_audio_update_step(&step) {
            UpdateStep::Pass => break,
            UpdateStep::WaitForFrame => {
                renderer.wait_while(15, || renderer.renders.load(SeqCst) == rendered);
                // The frame this update waited for also signalled the renderer event, and the update answers that frame. Left set, the event
                // let the game's next wait return at once, so its next update again found nothing rendered and waited for the following
                // frame, and so on until something delayed the game past a frame: every update waited about 5 ms. A game that updates under
                // its own sound lock then held that lock almost all the time. Xenoblade Chronicles 2 (one update a frame under its sound
                // mutex), traced for 2 minutes: 79 s with every update held (197 a second), its main thread waiting 135 ms a second for that
                // mutex, frames of about 100 ms as a menu opened with the CPU and GPU mostly idle; 33 s with none held, 12 ms a second.
                // Cleared under the render lock, which the render thread holds from its count through its signal, so a later frame's signal
                // is never lost.
                if renderer.renders.load(SeqCst) != rendered {
                    let event = EVENTS.lock().of(renderer.object());
                    let _rendering = RENDER.lock();
                    if !event.is_null() {
                        // SAFETY: the renderer's own event, alive until its Close.
                        unsafe { hle_clear_system_event(event) };
                    }
                    rendered = renderer.renders.load(SeqCst);
                }
                step.waited_for_frame = true;
                step.nothing_rendered_since = rendered == before;
            }
            UpdateStep::WaitForRoom => {
                // the render thread plays one every 5 ms, so catch-up frames keep real time
                renderer.wait_while(50, || renderer.queued() >= CATCH_UPS as u32);
                step.waited_for_room = true;
                step.queue_len = renderer.queued();
            }
            last @ (UpdateStep::CatchUpQueued | UpdateStep::CatchUpDropped) => {
                let caught_up = renderer.catch_ups.fetch_add(1, SeqCst) + 1;
                if caught_up <= 3 {
                    log(format_args!(
                        "audren: renderer {}: no frame rendered before update {count}, rendering a catch-up frame first ({caught_up} so far)",
                        renderer.index()
                    ));
                }
                // SAFETY: the renderer's system; its place in the queue, under the render lock.
                unsafe {
                    if last == UpdateStep::CatchUpQueued {
                        let _rendering = RENDER.lock();
                        let tail = renderer.tail.load(SeqCst); // only this update appends
                        let state = renderer.rendered.get();
                        let place = tail as usize % CATCH_UPS;
                        render_once(
                            renderer,
                            system,
                            &raw mut (*state).catch_up[place],
                            &raw mut (*state).catch_up_len[place],
                        );
                        renderer.tail.store(tail.wrapping_add(1), SeqCst);
                    } else {
                        // still full (the output stopped): rendered anyway, the output dropped
                        render_once(renderer, system, null_mut(), null_mut());
                    }
                }
                break;
            }
        }
    }
    if env_store::audren_trace() && count < 200 {
        log(format_args!(
            "audren update #{count} t={:.3} ms, {} frames rendered since the last update",
            now_ns() as f64 / 1e6,
            renderer.renders.load(SeqCst) - if updated { before } else { 0 }
        ));
    }
    let result = sdk();
    // The boost ends with the SDK's update lock, unless the thread's priority changed meanwhile (a class set in an SVC).
    if raised && pn_sched_audio_update_unboost(true, nice()) {
        set_nice(nice_before);
    }
    renderer
        .rendered_before
        .store(renderer.renders.load(SeqCst), SeqCst);
    renderer.updated.store(true, SeqCst);
    result
}

/// The renderers' state for the thread dump (`hle_thread.c` `svc_thread_dump`): a stalled audio clock shows as a render count that stops
/// while the updates go on. One line per renderer opened so far (a closed one's slot keeps its counts until the next open takes it).
#[unsafe(no_mangle)]
extern "C" fn dm_audren_dump() {
    let mut any = false;
    for (i, renderer) in RENDERERS.iter().enumerate() {
        let (updates, renders) = (renderer.updates.load(SeqCst), renderer.renders.load(SeqCst));
        if renderer.object().is_null() && updates == 0 && renders == 0 {
            continue;
        }
        any = true;
        log(format_args!(
            "audren: renderer {i} {}, {} effects ({}), {renders} renders, {updates} updates ({} catch-up), catch-up queue {} of {CATCH_UPS}",
            if renderer.open.load(SeqCst) {
                "open"
            } else {
                "closed"
            },
            renderer.effects.load(SeqCst),
            if renderer.holds() { "held" } else { "not held" },
            renderer.catch_ups.load(SeqCst),
            renderer.queued()
        ));
    }
    if !any {
        log(format_args!("audren: closed, no renderer opened yet"));
    }
}

// ---------- The output devices ----------
// One built-in speaker, stereo (the audio device service itself goes through IPC).

const DEVICE_NAME: &CStr = c"AudioBuiltInSpeakerOutput";

unsafe extern "C" fn active_device(name: *mut c_char) {
    // SAFETY: the game's AudioDeviceName, 256 bytes.
    unsafe { write_name(name, DEVICE_NAME) };
}

unsafe extern "C" fn list_devices(names: *mut c_char, n: c_int) -> c_int {
    if n <= 0 || names.is_null() {
        return 0;
    }
    // SAFETY: room for `n` of them.
    unsafe { active_device(names) };
    1
}

from_call_site! {
    open_with_event_at "pn_ar_open_at" open_with_event "x5";
    open_without_event_at "pn_ar_open0_at" open_without_event "x4";
}

takeovers! { pn_hle_audren_force:
    c"_ZN2nn5audio30GetAudioRendererWorkBufferSizeERKNS0_22AudioRendererParameterE" => work_size, c"renderer work buffer: DSP service budget, with extra local CPU backend storage supplied by the host";
    c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleEPNS_2os11SystemEventERKNS0_22AudioRendererParameterEPvm" => open_with_event_at, c"open the renderer (with event): CPU rendering + manual execution, the host starts a render thread";
    c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleERKNS0_22AudioRendererParameterEPvm" => open_without_event_at, c"open the renderer (no event): CPU rendering + manual execution, the host starts a render thread";
    c"_ZN2nn5audio18CloseAudioRendererENS0_19AudioRendererHandleE" => close, c"close the renderer: stop the host render thread first, then hand over to the SDK";
    c"_ZN2nn5audio6server16UpsamplerManager8AllocateEv" => allocate_upsampler, c"upsampler for a DeviceSink below 48 kHz: none with CPU rendering (no manager), the host resamples its output";
    c"_ZN2nn5audio6server24AudioRendererManagerImpl17AudioRendererImpl29ExecuteAudioRendererRenderingEv" => execute_impl, c"render one frame manually: SDK generates commands + CPU processing, the host takes the DeviceSink output";
    c"_ZN2nn5audio6server17AudioRenderSystem29ExecuteAudioRendererRenderingEv" => execute_system, c"render one frame manually (SDK 20, reached through the PLT): same as above, through the host's locked rendering";
    c"_ZN2nn5audio6server17AudioRenderSystem6UpdateEPvmS3_mPKvm" => update, c"renderer update: for a renderer with effects, if nothing was rendered since the last update, render a catch-up frame first (so effects get initialized), then hand over to the SDK";
    c"_ZN2nn5audio25ListAudioOutputDeviceNameEPNS0_15AudioDeviceNameEi" => list_devices, c"output device list: 1 built-in speaker";
    c"_ZN2nn5audio30GetActiveAudioOutputDeviceNameEPNS0_15AudioDeviceNameE" => active_device, c"active output device: built-in speaker";
    // the SDK 12 names (Engage): the same service, the same answers
    c"_ZN2nn5audio19ListAudioDeviceNameEPNS0_15AudioDeviceNameEi" => list_devices, c"output device list (SDK 12 name): 1 built-in speaker";
    c"_ZN2nn5audio24GetActiveAudioDeviceNameEPNS0_15AudioDeviceNameE" => active_device, c"active output device (SDK 12 name): built-in speaker";
}
