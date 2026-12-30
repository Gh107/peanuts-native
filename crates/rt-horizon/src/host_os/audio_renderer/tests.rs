// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The renderer over a stand-in for the SDK's, whose lists the tests write, and the output's stand-in device. The scenarios are those of the
//! C's own tests (`archive/c-reference/engine/host/tests/t_audren_*.c`).

use super::super::audio_out::tests::{HEARD, PHONE};
use super::super::test_host::{
    Event, GUEST, GUEST_THREADS, WAITS, alone, host_work, in_a_process, wait_for,
};
use super::*;
use std::mem::zeroed;
use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const GAME: *const c_void = std::ptr::without_provenance(0x1000);

// ---------- The SDK ----------

/// An AudioRendererImpl; its AudioRenderSystem lies at +0x60, as the default has it.
#[repr(C)]
struct Object {
    head: [u8; 0x60],
    system: [u8; 0x400],
}
static OBJECTS: [Shared<Object>; 6] = [const {
    Shared(UnsafeCell::new(Object {
        head: [0; 0x60],
        system: [0; 0x400],
    }))
}; 6];
struct Shared<T>(UnsafeCell<T>);
// SAFETY: only the addresses are used, and one test at a time.
unsafe impl<T> Sync for Shared<T> {}

static NEXT: AtomicUsize = AtomicUsize::new(0);
static UPDATES: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];
static NICE: AtomicI32 = AtomicI32::new(0);
/// The bytes the SDK's local renderer needs of a work buffer; 0: it takes any.
static NEEDS: AtomicUsize = AtomicUsize::new(0);
static FAILS: AtomicBool = AtomicBool::new(false);
/// The event form opens through the form without an event.
static NESTED: AtomicBool = AtomicBool::new(false);
static WORK: AtomicPtr<u8> = AtomicPtr::new(null_mut());
static CLOSED: AtomicUsize = AtomicUsize::new(0);
static ATTACHED: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());
static DESTROYED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// A look at the generate function that waits.
static SLOW: AtomicBool = AtomicBool::new(false);
static WAITING: AtomicBool = AtomicBool::new(false);

fn object(i: usize) -> *mut c_void {
    OBJECTS[i].0.get().cast()
}
fn system(i: usize) -> *mut u8 {
    // SAFETY: inside the object.
    unsafe { object(i).cast::<u8>().add(0x60) }
}
fn number(at: *mut u8) -> usize {
    (0..6).find(|&i| system(i) == at).unwrap()
}

/// The commands the next renders generate, and their mix buffers.
struct Commands {
    list: Vec<u64>,
    len: usize,
    mix: Vec<i32>,
}
static COMMANDS: Mutex<Commands> = Mutex::new(Commands {
    list: Vec::new(),
    len: 0,
    mix: Vec::new(),
});

/// A list of an SDK's layout: five commands, then a DeviceSink with two inputs of constant samples.
fn commands(sdk: u32, rate: u32, samples: u32, left: i32, right: i32) -> Commands {
    let mut mix = vec![left; samples as usize];
    mix.extend(vec![right; samples as usize]);
    let (id, size, inputs) = match sdk {
        4 => (0xf, 0x130, 0x120),
        5 => (0xf, 0x138, 0x120),
        6 => (0x10, 0x148, 0x130),
        21 => (0x14, 0x140, 0x128),
        _ => (0x13, 0x148, 0x130),
    };
    let len = 0x20 + 5 * 0x40 + size;
    let mut list = vec![0u64; len / 8];
    // SAFETY: inside the list, whose commands are 8-byte aligned.
    unsafe {
        let at = list.as_mut_ptr().cast::<u8>();
        at.add(4).cast::<u32>().write(6);
        at.add(8).cast::<*const i32>().write(mix.as_ptr());
        at.add(0x14).cast::<u32>().write(samples);
        at.add(0x18).cast::<u32>().write(rate);
        let put = |at: *mut u8, id: u8, size: usize| {
            if sdk == 21 {
                at.cast::<[u8; 2]>().write([1, id]);
                at.add(2).cast::<u16>().write(size as u16);
                return;
            }
            at.cast::<u32>().write(0xcafe_babe);
            if sdk <= 6 {
                at.add(4).cast::<[u16; 2]>().write([size as u16, id.into()]);
                at.add(0x10).write(1);
            } else {
                at.add(4).cast::<[u8; 2]>().write([1, id]);
                at.add(6).cast::<u16>().write(size as u16);
            }
        };
        for i in 0..5 {
            put(at.add(0x20 + i * 0x40), 6, 0x40);
        }
        let sink = at.add(0x20 + 5 * 0x40);
        put(sink, id, size);
        sink.add(inputs).cast::<u32>().write(2);
        if sdk == 4 {
            sink.add(inputs + 5).write(1);
        } else {
            sink.add(inputs + 6).cast::<u16>().write(1);
        }
    }
    Commands { list, len, mix }
}

unsafe extern "C" fn sdk_open(
    handle: *mut *mut c_void,
    parameter: *const u8,
    work: *mut c_void,
    size: usize,
) -> u32 {
    // SAFETY: as the hook calls it.
    unsafe {
        assert_eq!((word(parameter, DEVICE), word(parameter, MODE)), (1, 1));
        let needs = NEEDS.load(SeqCst);
        if needs != 0 {
            // the open asks for the size of the converted parameter, through the PLT
            assert_eq!(work_size(parameter), needs);
            if work.is_null() || work.addr() % WORK_PAGE != 0 || size < needs {
                return RES_FAIL;
            }
            work.cast::<u8>().write_bytes(0x5a, needs);
        }
        if FAILS.load(SeqCst) {
            return RES_FAIL;
        }
        WORK.store(work.cast(), SeqCst);
        let i = NEXT.fetch_add(1, SeqCst) % 6;
        handle.write(object(i));
        handle.add(1).write(null_mut());
    }
    RES_OK
}
unsafe extern "C" fn sdk_open_event(
    handle: *mut *mut c_void,
    event: *mut c_void,
    parameter: *const u8,
    work: *mut c_void,
    size: usize,
) -> u32 {
    // SAFETY: as above.
    unsafe {
        let result = if NESTED.load(SeqCst) {
            open_without_event(handle, parameter, work, size, GAME)
        } else {
            sdk_open(handle, parameter, work, size)
        };
        if result == RES_OK {
            handle.add(1).write(event); // which it signals after each render
        }
        result
    }
}
unsafe extern "C" fn sdk_close(_: *mut c_void, _: *mut c_void) {
    let (work, needs) = (WORK.load(SeqCst), NEEDS.load(SeqCst));
    if needs != 0 {
        // SAFETY: the storage of the open is alive through the SDK's teardown.
        assert_eq!(unsafe { work.add(needs - 1).read() }, 0x5a);
    }
    CLOSED.fetch_add(1, SeqCst);
}
extern "C" fn sdk_size(_: *const u8) -> usize {
    NEEDS.load(SeqCst)
}
unsafe extern "C" fn sdk_execute(object: *mut c_void, event: *mut c_void) {
    // SAFETY: the open's handle.
    unsafe {
        execute_impl(object.cast());
        if !event.is_null() {
            let event = Event::of(event);
            event.signals.fetch_add(1, SeqCst);
            event.set.store(1, SeqCst);
        }
    }
}
// The host reads the first 24 instructions of the SDK's update function for its lock: here no-operations, whatever the computer.
std::arch::global_asm!(
    ".text",
    ".p2align 4",
    "audren_test_update:",
    ".rept 24",
    #[cfg(target_arch = "x86_64")]
    ".long 0x90909090",
    #[cfg(target_arch = "aarch64")]
    "nop",
    ".endr",
    #[cfg(target_arch = "x86_64")]
    "jmp {update}",
    #[cfg(target_arch = "aarch64")]
    "b {update}",
    update = sym sdk_update,
);
unsafe extern "C" {
    fn audren_test_update();
}
extern "C" fn sdk_update(system: *mut u8) -> u32 {
    UPDATES[number(system)].fetch_add(1, SeqCst);
    NICE.store(nice(), SeqCst);
    RES_OK
}
extern "C" fn one() -> c_int {
    1
}
extern "C" fn sdk_buffer() -> *mut u8 {
    COMMANDS.lock().unwrap().list.as_mut_ptr().cast()
}
extern "C" fn sdk_generate() -> usize {
    COMMANDS.lock().unwrap().len
}
extern "C" fn nothing() {}
unsafe extern "C" fn sdk_destroy(event: *mut c_void) {
    DESTROYED.lock().unwrap().push(event.addr());
}
unsafe extern "C" fn sdk_attach(event: *mut c_void, handle: u32, managed: c_int, clear: c_int) {
    assert_eq!((managed, clear), (1, 1));
    ATTACHED.lock().unwrap().push((event.addr(), handle));
}
extern "C" fn sdk_readable() -> u32 {
    0x1002
}

fn guest(name: &str) -> *mut c_void {
    let is = |part: &str| name.contains(part);
    if is("15GenerateCommandENS_4Span") || is("LockMutex") || is("AudioRendererImpl") {
        return null_mut();
    }
    let function = if is("30GetAudioRendererWorkBufferSize") {
        sdk_size as *const c_void
    } else if is("17OpenAudioRenderer") {
        if is("SystemEvent") {
            sdk_open_event as *const c_void
        } else {
            sdk_open as *const c_void
        }
    } else if is("18CloseAudioRenderer") {
        sdk_close as *const c_void
    } else if is("29ExecuteAudioRendererRenderingENS0") {
        sdk_execute as *const c_void
    } else if is("AudioRenderSystem6Update") {
        audren_test_update as *const c_void
    } else if is("GetExecutionMode") || is("GetRenderingDevice") {
        one as *const c_void
    } else if is("GetCommandBufferWorkBufferEv") {
        sdk_buffer as *const c_void
    } else if is("GetCommandBufferWorkBufferSize") {
        sdk_generate as *const c_void
    } else if is("15GenerateCommandEPvm") {
        if SLOW.swap(false, SeqCst) {
            WAITING.store(true, SeqCst);
            thread::sleep(Duration::from_millis(100));
        }
        sdk_generate as *const c_void
    } else if is("18DestroySystemEvent") {
        sdk_destroy as *const c_void
    } else if is("33AttachReadableHandle") {
        sdk_attach as *const c_void
    } else if is("30GetReadableHandle") {
        sdk_readable as *const c_void
    } else if is("SdkMutexType") || is("CommandListProcessor") {
        nothing as *const c_void
    } else {
        panic!("the SDK has no {name}")
    };
    function.cast_mut()
}

fn begin() -> MutexGuard<'static, ()> {
    let guard = alone();
    *GUEST.lock().unwrap() = Some(guest);
    PHONE.reset();
    for flag in [&FAILS, &NESTED, &GUEST_THREADS] {
        flag.store(false, SeqCst);
    }
    for count in UPDATES.iter().chain([&NEEDS, &NEXT, &CLOSED]) {
        count.store(0, SeqCst);
    }
    for renderer in &RENDERERS {
        renderer.handle[0].store(null_mut(), SeqCst); // of a test that failed
    }
    ATTACHED.lock().unwrap().clear();
    DESTROYED.lock().unwrap().clear();
    *COMMANDS.lock().unwrap() = commands(16, 48000, 240, 1000, -1000);
    guard
}

/// An AudioRendererParameter that asks for the DSP service: the counts, and the revision where `layout` puts it: 9 at +0x34 (SDK 9 and later;
/// the bytes after its 0x38 are not the game's), 8 at +0x38 behind SDK 8's extra word, 0 nowhere.
fn parameter(effects: i32, layout: u32) -> [u8; PARAMETER] {
    let mut words = [0xa5a5_a5a5u32; PARAMETER / 4];
    words[..13].copy_from_slice(&[48000, 240, 24, 2, 96, 1, effects as u32, 0, 0, 0, 0, 0, 0]);
    match layout {
        9 => words[13] = 0x3956_4552,
        8 => (words[13], words[14]) = (0, 0x3856_4552),
        _ => {}
    }
    // SAFETY: the same bytes.
    unsafe { std::mem::transmute(words) }
}

struct Opened {
    renderer: &'static super::Renderer,
    object: *mut c_void,
    system: *mut u8,
}

/// Opened as a game does; its system is not known yet, as before its render thread's first render.
fn open_one(effects: i32, layout: u32, event: Option<&Event>) -> Opened {
    let mut handle = [null_mut(); 2];
    let parameter = parameter(effects, layout);
    let event = event.map_or(null_mut(), Event::at);
    // SAFETY: as a game's.
    let result = unsafe {
        open_with_event(
            handle.as_mut_ptr(),
            event,
            parameter.as_ptr(),
            null_mut(),
            0,
            GAME,
        )
    };
    assert_eq!(result, RES_OK);
    let object = handle[0];
    let renderer = RENDERERS.iter().find(|r| r.object() == object).unwrap();
    // SAFETY: inside the object.
    let system = unsafe { object.cast::<u8>().add(0x60) };
    Opened {
        renderer,
        object,
        system,
    }
}

impl Opened {
    /// As its render thread names it at its first render.
    fn named(self) -> Self {
        self.renderer.system.store(self.system, SeqCst);
        self
    }
    fn update(&self) {
        // SAFETY: the stand-in reads nothing of it.
        let result = unsafe {
            super::update(
                self.system,
                null_mut(),
                0,
                null_mut(),
                0,
                std::ptr::null(),
                0,
            )
        };
        assert_eq!(result, RES_OK);
    }
    fn updates(&self) -> usize {
        UPDATES[number(self.system)].load(SeqCst)
    }
    fn counts(&self) -> (u64, u64) {
        (
            self.renderer.catch_ups.load(SeqCst),
            self.renderer.renders.load(SeqCst),
        )
    }
    fn close(self) {
        // SAFETY: opened above.
        unsafe { super::close(self.object, self.renderer.handle[1].load(SeqCst)) };
        assert!(self.renderer.object().is_null());
    }
    /// Five updates in a row reach the SDK, and a held renderer renders a catch-up frame before each but the first (four fill the queue).
    fn check(&self, held: bool) {
        let (updates, counts) = (self.updates(), self.counts());
        (0..5).for_each(|_| self.update());
        assert_eq!(self.updates(), updates + 5);
        let more = if held { 4 } else { 0 };
        assert_eq!(self.counts(), (counts.0 + more, counts.1 + more));
    }
}

// ---------- Updates ----------

/// Only a renderer with effects is held for a rendered frame, or one of an unknown layout; others go straight to the SDK.
#[test]
fn updates_are_held_by_the_effect_count() {
    let _alone = begin();
    let (plain, effects) = (open_one(0, 9, None).named(), open_one(4, 8, None).named());
    assert!(!plain.renderer.holds() && effects.renderer.holds());
    let time = Instant::now();
    for _ in 0..5 {
        plain.update();
        effects.update();
    }
    assert!(
        time.elapsed() >= Duration::from_millis(15),
        "the first held update waits for the render thread's frame"
    );
    assert_eq!((plain.updates(), plain.counts()), (5, (0, 0)));
    assert_eq!((effects.updates(), effects.counts().0), (5, 4));
    // the queue is full and nobody plays: an update waits for room, then renders without keeping the output
    let time = Instant::now();
    effects.update();
    assert!(time.elapsed() >= Duration::from_millis(50));
    assert_eq!((effects.counts().0, effects.renderer.queued()), (5, 4));
    effects.close();
    let unknown = open_one(0, 0, None).named();
    assert_eq!(unknown.renderer.effects.load(SeqCst), -1);
    unknown.check(true);
    unknown.close();
    plain.close();
}

/// `DM_AUDREN_WAIT` set in any way holds every renderer; 1 waits for the render thread's frame first.
#[test]
fn the_wait_switch() {
    for value in ["1", "0", ""] {
        in_a_process(
            "host_os::audio_renderer::tests::wait_process",
            &[("DM_AUDREN_WAIT", value)],
        );
    }
}

#[test]
#[ignore = "a process of the_wait_switch"]
fn wait_process() {
    let _alone = begin();
    let on = env_store::audren_wait() == 1;
    for (effects, layout) in [(0, 9), (2, 8), (0, 0)] {
        let one = open_one(effects, layout, None).named();
        let time = Instant::now();
        one.check(true);
        assert!(!on || time.elapsed() >= Duration::from_millis(15));
        one.close();
    }
}

/// Two renderers opened and neither named yet: an update of one with effects waits until its render thread names it, at most 15 ms; without
/// effects there is nothing to wait for.
#[test]
fn an_update_before_the_first_render() {
    let _alone = begin();
    for (effects, named) in [(3, true), (0, true), (3, false)] {
        let (a, b) = (open_one(effects, 9, None), open_one(effects, 9, None));
        let drive = |one: &Opened| {
            DRIVEN.set(Some(one.renderer));
            // SAFETY: the stand-in's system.
            assert_eq!(unsafe { execute(one.system) }, RES_OK);
            DRIVEN.set(None);
        };
        let (waits, returned) = (WAITS.load(SeqCst), AtomicBool::new(false));
        let (known, time) = thread::scope(|scope| {
            if named {
                let (a, b, returned) = (Send2(&a), Send2(&b), &returned);
                scope.spawn(move || {
                    let (a, b) = (a, b);
                    // once the update waits, or without effects once it is done
                    wait_for("the update", || {
                        returned.load(SeqCst) || (effects > 0 && WAITS.load(SeqCst) > waits)
                    });
                    drive(a.0);
                    drive(b.0);
                });
            }
            let time = Instant::now();
            a.update();
            let known = a.renderer.system.load(SeqCst) == a.system;
            returned.store(true, SeqCst);
            (known, time.elapsed())
        });
        assert_eq!(a.updates(), 1);
        match (effects, named) {
            (0, _) => assert!(!known && a.counts().0 == 0),
            (_, false) => assert!(!known && time >= Duration::from_millis(15)),
            _ => {
                assert!(known);
                let before = a.counts().0;
                a.update();
                a.update(); // nothing renders between these two
                assert!(a.counts().0 > before);
            }
        }
        a.close();
        b.close();
        UPDATES[0].store(0, SeqCst);
        NEXT.store(0, SeqCst);
    }
}
struct Send2<'a>(&'a Opened);
// SAFETY: the stand-in's addresses.
unsafe impl Send for Send2<'_> {}

/// The frame an update waited for also signalled the renderer event; the update answers it, so the game's next wait waits for the next frame.
#[test]
fn an_answered_frames_signal_is_cleared() {
    let _alone = begin();
    let game = Event::default();
    let one = open_one(3, 9, Some(&game)).named();
    let own = EVENTS.lock().of(one.object);
    // SAFETY: the renderer's own event, which it has until its close.
    let own = unsafe { Event::of(own) };
    assert_eq!(own.bound.load(SeqCst), 1);
    one.update();
    let (renderer, waits) = (one.renderer, WAITS.load(SeqCst));
    let render = thread::spawn(move || {
        wait_for("the update waits", || WAITS.load(SeqCst) > waits);
        let _rendering = RENDER.lock();
        renderer.renders.fetch_add(1, SeqCst);
        own.set.store(1, SeqCst);
        renderer.queue_has_moved();
    });
    one.update();
    render.join().unwrap();
    assert_eq!((one.updates(), one.counts()), (2, (0, 1)));
    assert_eq!((own.clears.load(SeqCst), own.is_set()), (1, false));
    one.update(); // no frame comes: a catch-up frame, and no signal to clear
    assert_eq!((one.counts().0, own.clears.load(SeqCst)), (1, 1));
    one.close();
    assert_eq!(
        game.set.load(SeqCst),
        0,
        "the game's object is never touched"
    );
}

/// The boost lasts from before the catch-up render to after the SDK's update. Without the right to raise a priority it says so and goes on.
#[test]
fn the_update_boost() {
    in_a_process(
        "host_os::audio_renderer::tests::boost_process",
        &[("DM_AUDREN_BOOST", "1")],
    );
}

#[test]
#[ignore = "a process of the_update_boost"]
fn boost_process() {
    let _alone = begin();
    let allowed = thread::spawn(|| set_nice(AUDIO_NICE)).join().unwrap();
    let before = nice();
    let one = open_one(0, 9, None).named();
    one.update();
    let during = NICE.load(SeqCst);
    assert_eq!(during, if allowed { AUDIO_NICE } else { before });
    assert_eq!(nice(), before);
    one.close();
}

/// A guest thread that waits for the render lock counts as blocked: the render thread holds it through the signal that wakes the game's sound
/// thread, whose update then waits for the lock.
#[test]
fn a_wait_for_the_render_lock_is_host_work() {
    let _alone = begin();
    let outer = RENDER.lock();
    drop(RENDER.lock()); // the nested one of its render
    let before = WAITS.load(SeqCst);
    let waiter = thread::spawn(|| {
        drop(RENDER.lock());
        host_work()
    });
    wait_for("the wait counts", || WAITS.load(SeqCst) > before);
    assert!(!waiter.is_finished());
    drop(outer);
    assert_eq!(waiter.join().unwrap(), 0);
}

// ---------- Command lists ----------

fn new_shared(sink_id: i32) -> super::Shared {
    // SAFETY: zeros, as the static's.
    let mut shared: super::Shared = unsafe { zeroed() };
    shared.lists.sink_id = sink_id;
    shared
}

/// The output of each SDK's list, also after an empty, a truncated, an incomplete and a malformed one; a 32 kHz renderer's upsampler keeps its
/// history for itself.
#[test]
fn the_sinks_output_of_every_sdk() {
    let _alone = begin();
    for sdk in [4, 5, 6, 16, 21] {
        let mut shared = new_shared(if sdk == 21 { 0x14 } else { 0x13 });
        let mut out = SILENCE;
        let mut take = |shared: &mut super::Shared, i: usize, c: &mut Commands, len: usize| {
            let list = sdk::Span {
                start: c.list.as_mut_ptr().cast(),
                len,
            };
            out = [[7; 2]; PN_AUDREN_FRAME_MAX];
            // SAFETY: the list's bytes; one renderer of the test's.
            let n = unsafe { capture(&RENDERERS[i], shared, list, &mut out) };
            (n, out)
        };
        let mut good = commands(sdk, 48000, 240, 1000, -1000);
        let len = good.len;
        for short in [0, 0x1f, 0x20] {
            let mut empty = commands(sdk, 48000, 240, 0, 0);
            empty.list[0] = 0;
            assert_eq!(take(&mut shared, 0, &mut empty, short).0, 0);
        }
        // the third command zeroed, as Mario Kart 8 Deluxe's first list was: it must decide nothing
        let mut incomplete = commands(sdk, 48000, 240, 9, 9);
        incomplete.list[(0x20 + 0x80) / 8..(0x20 + 0xc0) / 8].fill(0);
        for _ in 0..3 {
            assert_eq!(take(&mut shared, 0, &mut incomplete, len).0, 0);
        }
        assert!(shared.lists.header == PnAudrenHeader::Unknown);
        let (n, got) = take(&mut shared, 0, &mut good, len);
        assert_eq!(n, 240, "SDK {sdk}");
        assert!(got[..240].iter().all(|s| *s == [1000, -1000]));
        // a malformed tail after a valid sink gives no samples, and later lists do again
        let (n, got) = take(&mut shared, 0, &mut incomplete, len);
        assert_eq!((n, got[0], shared.malformed), (0, [7; 2], true));
        assert_eq!(take(&mut shared, 0, &mut good, len).0, 240);

        let mut slow = commands(sdk, 32000, 160, 1000, -1000);
        let (n, got) = take(&mut shared, 0, &mut slow, len);
        assert_eq!((n, got[239]), (240, [1000, -1000]));
        let mut silent = commands(sdk, 32000, 160, 0, 0);
        let (n, got) = take(&mut shared, 1, &mut silent, len);
        assert_eq!(n, 240);
        assert!(got[..240].iter().all(|s| *s == [0, 0]));
        let mut odd = commands(sdk, 44100, 220, 1, 1);
        assert_eq!(take(&mut shared, 0, &mut odd, len).0, 0);
        assert!(shared.bad_rate);
        assert!(good.mix.len() == 480);
        for renderer in &RENDERERS[..2] {
            renderer.begin([null_mut(); 2], 0);
            renderer.open.store(false, SeqCst);
        }
    }
}

/// An SDK call that names only the system finds its own renderer; a system not seen yet is the one open renderer's whose system is not known.
#[test]
fn a_renderer_by_its_system() {
    let _alone = begin();
    let (a, b) = (open_one(0, 9, None), open_one(0, 9, None));
    let of = |system| renderer_of(system, &SLOTS.lock()).0.map(|r| r.index());
    assert_eq!(of(system(5)), None, "two unknown: not a guess");
    let a = a.named();
    assert_eq!(of(a.system), Some(a.renderer.index()));
    assert_eq!(of(b.system), Some(b.renderer.index()));
    assert_eq!(b.renderer.system.load(SeqCst), b.system);
    assert_eq!(of(system(5)), None, "no renderer left to be it");
    a.close();
    b.close();
}

/// Two threads render for the first time at once: the render thread, and a game that renders by itself. The late one must not set the sink's ID
/// again after the first list has shown the real one (SDK 4: 0xf): no later list would have a sink, and the game would be silent.
#[test]
fn a_late_first_render() {
    in_a_process("host_os::audio_renderer::tests::first_render_process", &[]);
}

#[test]
#[ignore = "a process of a_late_first_render"]
fn first_render_process() {
    let _alone = begin();
    *COMMANDS.lock().unwrap() = commands(4, 48000, 240, 1000, 1000);
    let one = open_one(0, 9, None).named();
    SLOW.store(true, SeqCst);
    let at = one.system.expose_provenance();
    let game = thread::spawn(move || {
        // SAFETY: the stand-in's system.
        unsafe { execute(std::ptr::with_exposed_provenance_mut(at)) }
    });
    wait_for("the game's look", || WAITING.load(SeqCst));
    DRIVEN.set(Some(one.renderer));
    // SAFETY: as above; the frame under the render lock.
    unsafe {
        assert_eq!(execute(one.system), RES_OK);
        assert_eq!(game.join().unwrap(), RES_OK);
        assert_eq!(execute(one.system), RES_OK);
        let _rendering = RENDER.lock();
        assert_eq!((*RENDER.shared.get()).lists.sink_id, 0xf);
        let rendered = one.renderer.rendered.get();
        assert_eq!(
            ((*rendered).frame_len, (*rendered).frame[0]),
            (240, [1000; 2])
        );
    }
    DRIVEN.set(None);
    one.close();
}

// ---------- Opening and closing ----------

/// The size a game is told, its buffer in both opens, the host's storage and the renderer's event until the close.
#[test]
fn the_work_buffer_and_the_event() {
    const SDK: usize = 0x76_0000;
    const SERVICE: usize = 0x61_d000;
    let _alone = begin();
    NEEDS.store(SDK, SeqCst);
    let mut words = [0u32; PARAMETER / 4];
    words[..14].copy_from_slice(&[
        48000,
        240,
        132,
        19,
        138,
        1,
        16,
        0,
        0,
        85,
        1800,
        0,
        0,
        0x3856_4552,
    ]);
    let size = |words: &[u32; PARAMETER / 4]| unsafe { work_size(words.as_ptr().cast()) };
    assert_eq!(size(&words), SERVICE);
    let mut unknown = words;
    unknown[13] = 0x4056_4552;
    assert_eq!(
        size(&unknown),
        SDK,
        "a revision the service's sizing does not know"
    );

    let buffer = WorkBuffer::new(SDK).unwrap();
    let work = buffer.1.cast::<c_void>();
    // SAFETY: the buffer's bytes, here and below.
    unsafe { buffer.1.write_bytes(0xa5, SDK) };
    let event = Event::default();
    let mut handle = [null_mut(); 2];
    let mut try_open = |event: *mut c_void, words: &[u32; PARAMETER / 4], work, size| {
        let (at, parameter) = (handle.as_mut_ptr(), words.as_ptr().cast());
        // SAFETY: as a game's.
        let result = unsafe {
            if event.is_null() {
                open_without_event(at, parameter, work, size, GAME)
            } else {
                open_with_event(at, event, parameter, work, size, GAME)
            }
        };
        (result, handle)
    };
    for route in 0..3 {
        NESTED.store(route == 2, SeqCst);
        let event = if route == 0 { null_mut() } else { event.at() };
        let (result, handle) = try_open(event, &words, work, SERVICE);
        assert_eq!(result, RES_OK);
        assert_ne!(WORK.load(SeqCst).cast(), work, "the host's storage");
        assert!(unsafe { (0..SERVICE).all(|i| buffer.1.add(i).read() == 0xa5) });
        let own = EVENTS.lock().of(handle[0]);
        assert_eq!(own.is_null(), route == 0);
        if route > 0 {
            assert_eq!(
                handle[1], own,
                "the SDK signals the renderer's event, never the game's"
            );
            assert_eq!(ATTACHED.lock().unwrap().pop(), Some((event.addr(), 0x1003)));
            assert_eq!(
                std::mem::take(&mut *DESTROYED.lock().unwrap()),
                [own.addr()]
            );
        }
        // SAFETY: opened above.
        unsafe { close(handle[0], handle[1]) };
        assert_eq!(CLOSED.swap(0, SeqCst), 1);
        assert_eq!(DESTROYED.lock().unwrap().len(), usize::from(route > 0));
        DESTROYED.lock().unwrap().clear();
        assert!(EVENTS.lock().of(handle[0]).is_null());
        assert!(objmap_del(handle[0]).is_null());
    }
    NESTED.store(false, SeqCst);

    FAILS.store(true, SeqCst);
    assert_eq!(try_open(event.at(), &words, work, SERVICE).0, RES_FAIL);
    assert!(EVENTS.lock().owner.iter().all(|owner| owner.is_null()));
    FAILS.store(false, SeqCst);
    for (work, size) in [
        (null_mut(), WORK_PAGE),
        (work.wrapping_byte_add(1), WORK_PAGE),
        (work, WORK_PAGE - 1),
        (work, SERVICE - WORK_PAGE),
    ] {
        assert_eq!(try_open(null_mut(), &words, work, size).0, RES_FAIL);
    }
    // a buffer that fits the SDK, and a renderer the game asks for on the CPU, keep the game's storage
    for cpu in [0, 1] {
        let mut words = words;
        words[DEVICE / 4] = cpu;
        if cpu == 1 {
            assert_eq!(size(&words), SDK);
        }
        let (result, handle) = try_open(null_mut(), &words, work, SDK);
        assert_eq!((result, WORK.load(SeqCst).cast()), (RES_OK, work));
        // SAFETY: opened above.
        unsafe { close(handle[0], handle[1]) };
    }
}

// ---------- The render threads ----------

/// Two renderers at once, each with its thread, blocks and output: what a sound card plays is one renderer's alone. Their updates come from two
/// game threads meanwhile, one is closed while it renders, and its slot takes the next.
#[test]
fn two_render_threads() {
    let _alone = begin();
    GUEST_THREADS.store(true, SeqCst);
    let event = Event::default();
    for round in 0..5 {
        *HEARD.lock().unwrap() = Some(Vec::new());
        let (a, b) = (open_one(2, 9, Some(&event)), open_one(0, 9, None));
        assert_ne!(a.renderer.index(), b.renderer.index());
        thread::scope(|scope| {
            for one in [Send2(&a), Send2(&b)] {
                scope.spawn(move || {
                    let one = one;
                    for _ in 0..20 {
                        one.0.update();
                        thread::sleep(Duration::from_millis(1));
                    }
                });
            }
        });
        let frames = |one: &Opened| one.renderer.frames.load(SeqCst);
        wait_for("both render", || frames(&a) > 8 && frames(&b) > 8);
        assert_eq!(a.renderer.system.load(SeqCst), a.system);
        let (slot, before) = (a.renderer.index(), frames(&b));
        a.close();
        wait_for("the other one goes on", || frames(&b) > before + 2);
        let c = open_one(1, 9, None);
        assert_eq!(c.renderer.index(), slot, "round {round}");
        c.close();
        b.close();
        let heard = HEARD.lock().unwrap().take().unwrap();
        assert!(heard.iter().any(|&(_, sample)| sample == 1000));
        assert!(
            heard
                .iter()
                .all(|(_, sample)| [0, 1000, -1000].contains(sample))
        );
    }
    assert!(EVENTS.lock().owner.iter().all(|owner| owner.is_null()));
    PHONE.reset();
}
