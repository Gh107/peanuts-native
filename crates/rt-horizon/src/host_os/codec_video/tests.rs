// SPDX-License-Identifier: GPL-3.0-only
// Most cases are igawa6's of engine/host/tests/t_codec_video.c.
//! The protocol as a game's player speaks it, over stand-ins of the decoders (`vpx/fake.rs`, `av1_decoder/dav1d/fake.rs`, `movie_avc/ndk/fake.rs`).

use super::pools::{
    dm_codec_is_video_mem, dm_codec_video_epoch, dm_codec_video_gen, dm_codec_video_writes,
    dm_native_image, initialize_alias, native_handle, pool_of, pool_size, preference, read_nv12,
    read_rgba,
};
use super::*;
use crate::host_os::lock;
use crate::host_os::test_host::{Event, GUEST, alone, in_a_process, wait_for};
use crate::vpx::fake;
use std::sync::MutexGuard;
use std::sync::atomic::Ordering::SeqCst;

static PAGES_HELD: AtomicI32 = AtomicI32::new(0);
static HOLDS: AtomicI32 = AtomicI32::new(0);
#[unsafe(no_mangle)]
extern "C" fn pn_mem_dirty_hold(_: *const c_void, _: usize) {
    HOLDS.fetch_add(1, SeqCst);
    PAGES_HELD.fetch_add(1, SeqCst);
}
#[unsafe(no_mangle)]
extern "C" fn pn_mem_dirty_unhold() {
    PAGES_HELD.fetch_sub(1, SeqCst);
}

/// nn::os::DestroySystemEvent: closing the handle unbinds the event.
unsafe extern "C" fn destroy_event(event: *mut c_void) {
    let event = unsafe { Event::of(event) };
    event.bound.store(0, SeqCst);
    event.set.store(0, SeqCst);
}
unsafe extern "C" fn look_at_event(event: *mut c_void) -> u32 {
    0x100 | u32::from(unsafe { Event::of(event) }.is_set())
}
unsafe extern "C" fn link_event(holder: *mut *mut c_void, event: *mut c_void) {
    unsafe { *holder = event };
}
fn find(name: &str) -> *mut c_void {
    if name.contains("InitializeMultiWaitHolder") {
        return link_event as *mut c_void;
    }
    if name.contains("DestroySystemEvent") {
        destroy_event as *mut c_void
    } else if name.contains("TryWaitSystemEvent") {
        look_at_event as *mut c_void
    } else {
        null_mut()
    }
}
fn begin() -> MutexGuard<'static, ()> {
    let alone = alone();
    *lock(&GUEST) = Some(find);
    fake::SLOW_US.store(0, SeqCst);
    alone
}

/// A decoder type or a pool type in the game's memory.
#[repr(C, align(16))]
struct Memory<const N: usize>([u8; N]);

struct Game {
    decoder: Box<Memory<0x400>>,
    pools: Vec<(Box<Memory<0x40>>, Vec<u8>)>,
    handles: [Handle; 4],
}

const NO_HANDLE: Handle = Handle {
    magic: 0,
    decoder: 0,
    buffer: 0,
    generation: 0,
};

#[derive(Debug, PartialEq)]
struct Seen {
    size: (u16, u16),
    time: i64,
    end: bool,
}

/// A picture of 16x16, or the size given, whose luma is `luma`.
const fn packet(luma: u8) -> [u8; 4] {
    [16, 16, luma, 1]
}

impl Game {
    /// `pools` of one 16x16 picture each, and an initialized decoder.
    fn new(codec: usize, pools: usize) -> Self {
        let mut game = Self {
            decoder: Box::new(Memory([0; 0x400])),
            pools: vec![],
            handles: [NO_HANDLE; 4],
        };
        for _ in 0..pools {
            game.add_pool((16, 16), 1);
        }
        // SAFETY: the game's memory, here and below.
        unsafe {
            let to = game.at();
            let form = match codec {
                VP8 => initialize_without_work::<VP8>,
                VP9 => initialize_without_work::<VP9>,
                H264 => initialize_without_work::<H264>,
                _ => initialize_without_work::<AV1>,
            };
            assert_eq!(form(to, 0x10000, 16, 16, 1, 1, 3), 0);
        }
        assert!(game.event().bound.load(SeqCst) == 1 && game.event().is_set());
        game
    }

    fn at(&mut self) -> Type {
        self.decoder.0.as_mut_ptr().cast()
    }
    fn event(&mut self) -> &'static Event {
        unsafe { Event::of(self.at().cast::<u8>().add(EVENT).cast()) }
    }
    fn host(&mut self) -> &'static Decoder {
        unsafe { decoder_of(self.at()) }.unwrap()
    }
    fn pool(&mut self, i: usize) -> *mut *mut Pool {
        self.pools[i].0.0.as_mut_ptr().cast()
    }

    fn add_pool(&mut self, (w, h): (u16, u16), pictures: u32) -> usize {
        let preference = preference(w, h, 3, 0);
        let (mut size, mut align) = (0, 0);
        unsafe {
            assert_eq!(pool_size(&mut size, &mut align, &preference, pictures), 0);
            let mut memory = vec![0u8; size as usize];
            let at = memory.as_mut_ptr();
            self.pools.push((Box::new(Memory([0x55; 0x40])), memory));
            let to = self.pool(self.pools.len() - 1);
            assert_eq!(pools::initialize(to, at, size, &preference, pictures), 0);
        }
        self.pools.len() - 1
    }

    fn register(&mut self, i: u32, pool: usize) {
        unsafe {
            let pool = self.pool(pool);
            assert_eq!(super::register(self.at(), i, pool, 0), 0);
        }
        self.acquire(i);
    }
    fn acquire(&mut self, i: u32) {
        let (mut index, mut handle) = (99, NO_HANDLE);
        assert_eq!(unsafe { acquire(&mut index, &mut handle, self.at()) }, 0);
        assert_eq!(index, i);
        self.handles[i as usize] = handle;
    }
    /// Gives buffer `i` back to the decoder and acquires it again, with its new handle.
    fn release(&mut self, i: u32) {
        unsafe { release(self.at(), i, self.handles[i as usize]) };
        self.acquire(i);
    }
    fn there(&self, i: u32) -> bool {
        unsafe { sync::try_wait(&self.handles[i as usize]) }
    }
    fn submit(&mut self, data: &[u8], time: i64, end: bool) -> u32 {
        let mut id = 0;
        let n = data.len() as u64;
        unsafe { super::submit(&mut id, self.at(), data.as_ptr(), n, time, end.into()) }
    }
    fn properties(&mut self, i: u32) -> Option<Seen> {
        let (mut w, mut h, mut cw, mut ch) = (0, 0, 0, 0);
        let (mut time, mut end) = (0, false);
        let result = unsafe {
            properties(
                &mut w,
                &mut h,
                &mut cw,
                &mut ch,
                &mut time,
                &mut end,
                self.at(),
                i,
            )
        };
        assert_eq!((w, h), (cw, ch));
        assert!(result == 0 || result == NONE);
        let size = (w, h);
        (result == 0).then_some(Seen { size, time, end })
    }
    fn held(&mut self) -> usize {
        self.host().state.lock().held.len()
    }
    /// The first luma sample of pool `pool`'s picture.
    fn luma(&mut self, pool: usize, (w, h): (u16, u16)) -> u8 {
        let n = u64::from(w) * u64::from(h);
        let mut nv12 = vec![0u8; n as usize * 3 / 2];
        let (w8, luma) = (w.into(), nv12.as_mut_ptr());
        unsafe {
            let chroma = luma.add(n as usize);
            let pool = self.pool(pool);
            assert_eq!(
                read_nv12(pool, 0, 0, 0, w, h, luma, w8, n, chroma, w8, n / 2),
                0
            );
        }
        nv12[0]
    }
    fn finalize(&mut self) {
        unsafe {
            assert_eq!(super::finalize(self.at()), 0);
            assert!(decoder_of(self.at()).is_none());
            let event = Event::of(self.decoder.0.as_ptr().add(EVENT).cast());
            assert_eq!(event.bound.load(SeqCst), 0, "destroyed");
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        for i in 0..self.pools.len() {
            unsafe { pools::finalize(self.pool(i)) };
        }
    }
}

const fn seen(time: i64) -> Option<Seen> {
    Some(Seen {
        size: (16, 16),
        time,
        end: false,
    })
}

#[test]
fn every_way_through_the_protocol() {
    let _alone = alone();
    let run = |case: &str, switches: &[(&str, &str)]| {
        in_a_process(&format!("host_os::codec_video::tests::{case}"), switches);
    };
    let here = ("DM_CODEC_THREAD", "0");
    run("on_the_submitting_thread", &[here]);
    run("on_the_submitting_thread", &[here, ("DM_CODEC_STATS", "1")]);
    run("a_stream_the_host_ends", &[here, ("DM_MOVIE_SKIP", "all")]);
    run("the_decode_thread", &[]);
    run("the_decode_thread", &[("DM_CODEC_STATS", "1")]);
    for thread in ["0", "1"] {
        let on = ("DM_CODEC_THREAD", thread);
        run("av1", &[on, ("DM_AV1_DAV1D", "1")]);
        run("av1", &[on, ("DM_AV1_DAV1D", "fp")]);
    }
}

#[test]
fn pool_memory() {
    let _alone = begin();
    let (mut size, mut align) = (0, 0);
    unsafe {
        for (n, want) in [(0, 32768), (3, 3 * 32768)] {
            assert_eq!(
                pool_size(&mut size, &mut align, &preference(17, 129, 3, 0), n),
                0
            );
            assert_eq!((size, align), (want, 0x4000));
        }
        let mut alias = null_mut::<Pool>().wrapping_byte_add(0x55);
        assert_eq!(initialize_alias(&mut alias), INVALID);
        assert!(alias.is_null() && pool_of(&alias).is_none());
    }
}

#[test]
#[ignore = "run by every_way_through_the_protocol"]
fn on_the_submitting_thread() {
    let _alone = begin();
    let mut game = Game::new(VP9, 3);
    let event = game.event();
    let mut its = null_mut();
    unsafe {
        assert_eq!(submission_event(&mut its, game.at()), 0);
        assert_eq!(its, returned_submission_event(game.at()));
        assert_eq!(its, event.at());
    }
    // registering makes a buffer acquirable at once, its handle signalled; an empty queue answers 3604
    for i in 0..2 {
        game.register(i, i as usize);
        assert!(game.there(i) && game.handles[i as usize].generation == 0);
    }
    let (mut index, mut handle) = (0, NO_HANDLE);
    assert_eq!(unsafe { acquire(&mut index, &mut handle, game.at()) }, NONE);
    assert_eq!(game.properties(0), None);
    // released: a new handle that signals once a picture is in the buffer
    game.release(0);
    assert!(!game.there(0) && game.handles[0].generation == 1 && game.properties(0).is_none());
    assert_eq!(game.submit(&packet(81), 1000, false), 0);
    assert!(game.there(0));
    assert_eq!(game.properties(0), seen(1000));
    assert_eq!(game.luma(0, (16, 16)), 81);
    let (mut luma, mut chroma, mut rgba) = ([0u8; 256], [0u8; 128], [9u8; 1024]);
    unsafe {
        let pool = game.pool(0);
        let (y, uv) = (luma.as_mut_ptr(), chroma.as_mut_ptr());
        assert_eq!(read_nv12(pool, 0, 0, 0, 16, 16, y, 16, 256, uv, 16, 128), 0);
        assert!(
            luma == [81; 256] && chroma == [128; 128],
            "two planes of their own"
        );
        assert_eq!(
            read_rgba(pool, 0, 0, 0, 16, 16, rgba.as_mut_ptr(), 64, 1024),
            0
        );
        assert!(rgba.chunks(4).all(|p| p == [76, 76, 76, 255]));
        assert_eq!(
            &game.pools[0].1[..4],
            &rgba[..4],
            "and in the pool's memory"
        );
        // a picture that is not there is black, and a part of one is not served
        let pool = game.pool(1);
        assert_eq!(
            read_rgba(pool, 0, 0, 0, 16, 16, rgba.as_mut_ptr(), 64, 1024),
            0
        );
        assert_eq!(rgba, [0; 1024]);
        assert_eq!(read_nv12(pool, 0, 0, 0, 16, 16, y, 16, 256, uv, 16, 128), 0);
        assert!(luma == [16; 256] && chroma == [128; 128]);
        let pool = game.pool(0);
        assert_eq!(
            read_rgba(pool, 0, 2, 0, 8, 8, rgba.as_mut_ptr(), 32, 1024),
            0
        );
        assert_eq!(rgba, [0; 1024]);
    }
    // no released buffer: pictures wait; the event goes down at PN_VIDEO_READY of them, packets are refused at HOLD
    for i in 0..HOLD {
        assert_eq!(game.submit(&packet(1), 2000 + i as i64, false), 0);
        assert_eq!(event.is_set(), i + 1 < PN_VIDEO_READY as usize);
    }
    assert_eq!(game.submit(&packet(1), 9999, false), BUSY);
    assert_eq!((game.held(), event.is_set()), (HOLD, false));
    game.release(1); // takes the oldest
    assert_eq!((game.held(), event.is_set()), (HOLD - 1, false));
    assert!(game.there(1));
    assert_eq!(game.properties(1), seen(2000));
    // a sync point event armed on a filled buffer is signalled at once
    #[repr(C, align(16))]
    struct Armed(Event, [u8; 0x70]);
    let mut memory = Armed(Event::default(), [0xee; 0x70]);
    let armed: *mut sync::Event = std::ptr::from_mut(&mut memory).cast();
    let set = || unsafe { sync::try_wait_event(armed.cast()) };
    game.release(0);
    unsafe {
        assert_eq!(sync::create(armed), 0);
        assert_eq!(Event::of(armed.cast()).bound.load(SeqCst), 1);
        let mut holder = null_mut::<c_void>();
        sync::initialize_holder((&raw mut holder).cast(), armed.cast());
        assert_eq!(holder, armed.cast());
        sync::request(armed, &game.handles[0]);
        assert!(set());
        // the other waiting pictures go out; below the mark the event is up again
        let mut i = 1;
        while game.held() != 0 {
            game.release(i);
            i ^= 1;
            assert_eq!(event.is_set(), game.held() < PN_VIDEO_READY as usize);
        }
        // armed on one that is not: when the picture lands
        game.register(2, 2);
        game.release(2);
        sync::request(armed, &game.handles[2]);
        assert!(!set() && !game.there(2));
        assert_eq!(game.submit(&packet(3), 3000, false), 0);
        assert!(set() && game.there(2));
        // cancelled: nothing signals it any more
        game.release(2);
        sync::request(armed, &game.handles[2]);
        sync::cancel(armed);
        assert_eq!(game.submit(&packet(3), 3001, false), 0);
        assert!(!set());
        sync::destroy(armed);
        assert_eq!(Event::of(armed.cast()).bound.load(SeqCst), 0);
    }
    // the end of the stream with no data: the next released buffer carries it, with no picture
    assert_eq!(game.submit(&[], 0, true), 0);
    game.release(2);
    let end = Seen {
        size: (0, 0),
        time: 0,
        end: true,
    };
    assert_eq!(game.properties(2), Some(end));
    // and with data: its last picture does, of which there are two
    game.release(0);
    game.release(1);
    assert_eq!(game.submit(&[16, 16, 5, 2], 3500, true), 0);
    assert_eq!(game.properties(0), seen(3500));
    assert!(game.properties(1).unwrap().end);
    // a pool finalized while its buffer is still registered: the buffer keeps working, its picture has nowhere to go
    unsafe { pools::finalize(game.pool(1)) };
    game.release(1);
    assert!(!game.there(1));
    assert_eq!(game.submit(&packet(4), 4000, false), 0);
    assert_eq!(game.properties(1), seen(4000));
    // another size than the pool's
    game.release(0);
    assert_eq!(game.submit(&[24, 8, 200, 1], 4100, false), 0);
    assert_eq!(game.properties(0).unwrap().size, (24, 8));
    assert_eq!(game.luma(0, (24, 8)), 200);
    // a packet the decoder refuses gives nothing, and none of its earlier pictures
    assert_eq!(game.submit(&[1, 2, 3], 4200, false), 0);
    assert_eq!(game.held(), 0);
    // a flush drops the waiting pictures and starts the decoder over
    assert_eq!(game.submit(&packet(1), 5000, false), 0);
    unsafe { assert_eq!(stop(game.at()), 0) };
    assert!(game.held() == 0 && event.is_set() && fake::OPEN.load(SeqCst) == 1);
    unsafe { hle_clear_system_event(event.at()) };
    assert_eq!(unsafe { start(game.at()) }, 0);
    assert!(event.is_set(), "ready from Start on");
    // unregistered: no longer acquirable
    unsafe {
        release(game.at(), 0, NO_HANDLE);
        assert_eq!(unregister(game.at(), 0), 0);
        assert_eq!(acquire(&mut index, &mut handle, game.at()), NONE);
        assert_eq!(unregister(game.at(), 99), INVALID);
        assert_eq!(super::register(game.at(), 99, null_mut(), 0), INVALID);
        assert_eq!(submit_encrypted(), INVALID);
    }
    let (at, at_handle) = (game.at(), game.handles[2]);
    game.finalize();
    assert_eq!(fake::OPEN.load(SeqCst), 0);
    // calls and handles that outlive the decoder
    unsafe {
        assert!(sync::try_wait(&at_handle));
        assert_eq!(submit(&mut 0, at, null_mut(), 0, 0, 0), INVALID);
        assert_eq!(super::finalize(at), 0);
        assert_eq!(stop(at), 0);
        assert!(returned_submission_event(at).is_null());
    }
    // a decoder in the same memory, cleared in between (Donkey Kong Bananza's second movie): its event is bound anew
    let mut again = Game::new(VP8, 1);
    again.register(0, 0);
    for i in 0..8 {
        again.release(0);
        assert_eq!(again.submit(&packet(9), 10000 + i, false), 0);
        assert_eq!(
            again.properties(0),
            seen(10000 + i),
            "no end the player did not send"
        );
    }
    again.finalize();
}

/// `DM_MOVIE_SKIP=all`: the stream ends once, on the 5th packet; those the player still sends give no picture and no second end; a flush starts a
/// new stream.
#[test]
#[ignore = "run by every_way_through_the_protocol"]
fn a_stream_the_host_ends() {
    let _alone = begin();
    let mut game = Game::new(VP9, 1);
    game.register(0, 0);
    for i in 0..5 {
        game.release(0);
        assert_eq!(game.submit(&packet(1), i, false), 0);
        assert_eq!(game.properties(0).unwrap().end, i == 4);
    }
    game.release(0);
    for i in 0..3 {
        assert_eq!(game.submit(&packet(1), i, false), 0);
    }
    assert!(!game.there(0) && game.held() == 0);
    unsafe { stop(game.at()) };
    assert_eq!(game.submit(&packet(1), 7, false), 0);
    assert_eq!(game.properties(0), seen(7));
    game.finalize();
}

/// Submit returns at once and the picture comes from the thread, which decodes while the pictures have room; the packets queue apart.
#[test]
#[ignore = "run by every_way_through_the_protocol"]
fn the_decode_thread() {
    let _alone = begin();
    let mut game = Game::new(VP9, 1);
    game.register(0, 0);
    for i in 0..4 {
        game.release(0);
        assert_eq!(game.submit(&packet(i as u8), i, false), 0);
        wait_for("the picture", || game.there(0));
        assert_eq!(game.properties(0), seen(i));
        assert_eq!(game.luma(0, (16, 16)), i as u8);
    }
    let host = game.host();
    let queued = || host.state.lock().queued;
    for i in 0..HOLD as i64 {
        assert_eq!(game.submit(&packet(1), i, false), 0);
    }
    wait_for("the pictures", || {
        host.state.lock().held.len() == HOLD && queued() == 0
    });
    let mut n = 0;
    while game.submit(&packet(1), 100 + n, false) == 0 {
        n += 1;
    }
    assert_eq!(
        (n, queued()),
        (i64::from(PN_VIDEO_PACKETS), PN_VIDEO_PACKETS)
    );
    assert!(!game.event().is_set());
    // every picture in order, one a release, while more packets come
    for i in 0..60 {
        game.release(0);
        wait_for("the next picture", || game.there(0));
        let time = if i < HOLD as i64 {
            i
        } else {
            100 + i - HOLD as i64
        };
        assert_eq!(game.properties(0), seen(time));
    }
    unsafe { assert_eq!(stop(game.at()), 0) };
    assert!(queued() == 0 && game.held() == 0 && game.event().is_set());
    // a flush and Finalize while the thread is inside the codec, with packets queued behind
    fake::SLOW_US.store(3000, SeqCst);
    for i in 0..5 {
        game.submit(&packet(1), 200 + i, false);
    }
    wait_for("the codec", || host.state.lock().busy);
    unsafe { assert_eq!(stop(game.at()), 0) };
    assert_eq!(queued(), 0);
    game.release(0);
    assert_eq!(game.submit(&packet(1), 300, false), 0);
    wait_for("the picture", || game.there(0));
    assert_eq!(game.properties(0), seen(300), "none of the old stream's");
    for i in 0..5 {
        game.submit(&packet(1), 400 + i, false);
    }
    game.finalize();
    assert_eq!(fake::OPEN.load(SeqCst), 0);
    // pools that come and go while the thread writes into their buffer
    fake::SLOW_US.store(0, SeqCst);
    let mut game = Game::new(VP9, 0);
    for i in 0..200 {
        let pool = game.add_pool((16, 16), 1);
        game.register(0, pool);
        game.release(0);
        // pictures with no buffer to go into pile up until it refuses
        assert!([0, BUSY].contains(&game.submit(&packet(1), i, false)));
        unsafe {
            pools::finalize(game.pool(pool));
            while acquire(&mut 0, &mut NO_HANDLE.clone(), game.at()) == 0 {}
            assert_eq!(unregister(game.at(), 0), 0);
        }
    }
    game.finalize();
}

/// Both ways of dav1d, whose pictures are 16x8 here: every picture once, in order, with its packet's time, and the pool's RGBA.
#[test]
#[ignore = "run by every_way_through_the_protocol"]
fn av1() {
    let _alone = begin();
    let mut game = Game::new(AV1, 0);
    let parallel = env_store::av1_dav1d() == Some(c"fp");
    let backend = game.host().state.lock().backend.clone();
    assert_eq!(backend, "dav1d");
    let pool = game.add_pool((16, 8), 1);
    game.register(0, pool);
    let mut out = vec![];
    let mut ended = false;
    game.release(0);
    // with several frames at a time they come some packets later
    let mut n = 0;
    while !ended {
        if n < 20 {
            n += 1;
            assert_eq!(game.submit(&[0x12, 0, 0x32, 1, n], n.into(), n == 20), 0);
        }
        if !parallel || n == 20 {
            wait_for("a picture", || game.there(0));
        }
        while !ended && game.there(0) {
            let seen = game.properties(0).unwrap();
            assert_eq!(seen.size, (16, 8));
            let luma = game.luma(pool, (16, 8));
            let grey = ((f64::from(luma) - 16.0) * 255.0 / 219.0).round() as u8;
            assert_eq!(game.pools[pool].1[..4], [grey, grey, grey, 255]);
            out.push((luma, seen.time));
            ended = seen.end;
            game.release(0);
        }
    }
    assert_eq!(out, (1..=20).map(|n| (n as u8, n)).collect::<Vec<_>>());
    assert_eq!(HOLDS.load(SeqCst) > 0, parallel);
    assert_eq!(PAGES_HELD.load(SeqCst), 0);
    game.finalize();
}

/// Every form of Initialize, for each codec: a decoder of the size and codec asked for, which Finalize ends.
#[test]
fn every_form_of_initialize() {
    let _alone = begin();
    let mut game = Game::new(VP9, 0);
    game.finalize();
    let at = game.at();
    let null = null_mut::<c_void>();
    let mut check = |codec: usize, result: u32, parameters: usize| {
        assert_eq!(result, 0);
        let host = game.host();
        assert_eq!((host.codec, host.width, host.height), (codec, 640, 360));
        assert_eq!(host.parameters.len(), parameters);
        game.finalize();
    };
    // beside the size, what a guest leaves in the upper half of a register
    let (w, h) = (0xabcd_0280, 0xabcd_0168);
    unsafe {
        check(VP8, initialize::<VP8>(at, null, 0, 0, 640, 360, 1, 1, 3), 0);
        check(
            VP9,
            initialize_by_transfer::<VP9>(at, null, 0, 0, w, h, 1, 1, 3, 0),
            0,
        );
        check(AV1, initialize_by_remote::<AV1>(at, 0, w, h, 1, 1, 3, 0), 0);
        check(AV1, initialize_19::<AV1>(at, 0, 0, w, h, 1, 1, 3), 0);
        let sets = [0, 0, 0, 1, 0x67, 66, 0, 30, 0xda];
        let (p, n) = (sets.as_ptr(), sets.len() as u64);
        check(
            H264,
            initialize_h264(at, null, 0, 0, w, h, 1, 1, 3, 0, p, n),
            9,
        );
        check(
            H264,
            initialize_h264_by_remote(at, 0, w, h, 1, 1, 3, 0, p, n),
            9,
        );
        check(H264, initialize_h264_19(at, 0, 0, w, h, 1, 1, 3, p, n), 9);
    }
}

/// The GPU route: a handle names a picture in the pool's memory, and what the texture cache asks about it.
#[test]
fn native_images() {
    let _alone = begin();
    let mut game = Game::new(VP9, 0);
    let pool = game.add_pool((100, 10), 3);
    let memory = game.pools[pool].1.as_ptr();
    let size = game.pools[pool].1.len() / 3;
    unsafe {
        let handle = native_handle(game.pool(pool), 2);
        assert_eq!(handle & 0xff, 2);
        assert_eq!(
            handle >> 8,
            native_handle(game.pool(pool), 0) >> 8,
            "its place stays"
        );
        assert_eq!(native_handle(game.pool(pool), 3), 0);
        let ask = |handle| {
            let (mut at, mut size, mut w, mut h, mut stride) = (null_mut(), 0, 0, 0, 0);
            let found = dm_native_image(handle, &mut at, &mut size, &mut w, &mut h, &mut stride);
            (found == 1).then_some((at.cast_const(), size as usize, w, h, stride))
        };
        let stride = pn_hz_video_layout(100, 10).stride;
        assert!(stride > 400, "a row of 400 bytes is filled up");
        let want = (memory.add(2 * size), size, 100, 10, stride);
        assert_eq!(ask(handle), Some(want));
        assert!(ask(0).is_none() && ask(200 << 8).is_none() && ask(999 << 8).is_none());
        let video = |at: *const u8| {
            let mut stride = 0;
            (dm_codec_is_video_mem(at.cast(), 0, &mut stride) == 1).then_some(stride)
        };
        assert_eq!(video(memory.add(5)), Some(stride));
        assert_eq!(video(memory.add(3 * size)), None);
        // a picture written raises its counts
        let (epoch, writes) = (dm_codec_video_epoch(), dm_codec_video_writes());
        let before = dm_codec_video_gen(memory.cast());
        assert_eq!(before, 1);
        game.register(0, pool);
        for luma in [40, 50] {
            game.release(0);
            assert_eq!(game.submit(&[100, 10, luma, 1], 0, false), 0);
            wait_for("the picture", || game.there(0));
        }
        assert_eq!(dm_codec_video_gen(memory.cast()), 2);
        assert_eq!(dm_codec_video_gen(null_mut()), 2);
        assert_eq!(
            (dm_codec_video_epoch(), dm_codec_video_writes()),
            (epoch, writes + 2)
        );
        let row = std::slice::from_raw_parts(memory.add(9 * stride as usize), 400);
        assert!(row.chunks(4).all(|p| p == [40, 40, 40, 255]));
        pools::finalize(game.pool(pool));
        assert!(ask(handle).is_none() && video(memory).is_none());
        assert!(dm_codec_video_epoch() > epoch && dm_codec_video_gen(memory.cast()) == 0);
    }
    game.finalize();
}

/// H.264 through the protocol: the parameter sets of Initialize, pictures by their times (in ns), all of them at the end of the stream.
#[test]
fn h264() {
    use crate::movie_avc::stream::tests::{Kind, MAIN_720, Sps, pps};
    let _alone = begin();
    let mut game = Game::new(H264, 1);
    let sps = Sps {
        width: 1,
        height: 1,
        poc: 2,
        ..MAIN_720
    };
    game.register(0, 0);
    let start = [0, 0, 0, 1];
    for n in 0..4 {
        game.release(0);
        let kind = if n == 0 { Kind::Idr } else { Kind::Reference };
        let slice = sps.slice(kind, n, 0, 0);
        let unit = [
            &start[..],
            &sps.nal(),
            &start,
            &pps(0, 0, false),
            &start,
            &slice,
        ]
        .concat();
        let time = i64::from(n) * 33_000_000;
        assert_eq!(game.submit(&unit, time, n == 3), 0);
        wait_for("the picture", || game.there(0));
        assert_eq!(
            game.properties(0).map(|p| (p.time, p.end)),
            Some((time, n == 3))
        );
    }
    game.finalize();
}

/// A sync point event armed for each picture, while the decode thread fills the buffer: no signal is lost between the two.
#[test]
fn an_event_for_every_picture() {
    let _alone = begin();
    let mut game = Game::new(VP9, 2);
    game.register(0, 0);
    game.register(1, 1);
    #[repr(C, align(16))]
    struct Armed(Event, [u8; 0x70]);
    let mut memory = Armed(Event::default(), [0; 0x70]);
    let armed: *mut sync::Event = std::ptr::from_mut(&mut memory).cast();
    unsafe { sync::create(armed) };
    for n in 0..300u32 {
        let i = n & 1;
        game.release(i);
        unsafe { sync::request(armed, &game.handles[i as usize]) };
        assert_eq!(game.submit(&packet(n as u8), n.into(), false), 0);
        wait_for("the event", || unsafe {
            sync::try_wait_event(armed.cast())
        });
        assert!(game.there(i));
        assert_eq!(game.properties(i), seen(n.into()));
    }
    unsafe { sync::destroy(armed) };
    game.finalize();
}
