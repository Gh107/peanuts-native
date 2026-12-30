// SPDX-License-Identifier: GPL-3.0-only
// Many cases are igawa6's of engine/host/tests/t_movie_vpx.c.
//! The protocol as a game's player speaks it, over a movie library of the tests' own and stand-ins of the decoders. A packet of VP8 or VP9 is a
//! picture's width, height and luma, and how many pictures it gives (`vpx/fake.rs`). `tests/test_movie_streams.py` has the real stb_vorbis.

use super::*;
use crate::host_os::lock;
use crate::host_os::test_host::{Event, GUEST, GUEST_THREADS, alone, wait_for};
use crate::movie_avc::stream::tests::{Kind as Slice, MENU, Sps, pps};
use crate::movie_vorbis::tests as sound;
use crate::vpx::fake;
use std::collections::HashMap;
use std::sync::MutexGuard;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

// ---- The movie library ----

#[derive(Default)]
struct Buffer {
    data: Vec<u8>,
    /// Memory of someone else's, instead.
    at: Option<*mut u8>,
    capacity: usize,
    range: (i32, i32),
    sync: usize,
}
impl Buffer {
    fn of(n: usize) -> Self {
        Self {
            data: vec![9; n],
            capacity: n,
            ..Self::default()
        }
    }
    fn raw(&mut self) -> *mut c_void {
        std::ptr::from_mut(self).cast()
    }
}

#[derive(Default)]
struct Data {
    ints: HashMap<String, i32>,
    buffers: HashMap<String, Buffer>,
}
impl Data {
    fn raw(&mut self) -> *mut c_void {
        std::ptr::from_mut(self).cast()
    }
    fn bytes(mut self, key: &str, bytes: &[u8]) -> Self {
        let buffer = Buffer {
            data: bytes.to_vec(),
            range: (0, bytes.len() as i32),
            ..Buffer::default()
        };
        self.buffers.insert(key.into(), buffer);
        self
    }
}

unsafe fn text(key: *const c_char) -> String {
    unsafe { CStr::from_ptr(key) }.to_str().unwrap().into()
}
unsafe extern "C" fn signal_event(event: *mut c_void) {
    let event = unsafe { Event::of(event) };
    event.signals.fetch_add(1, SeqCst);
}
unsafe extern "C" fn set_data(buffer: &mut Buffer, data: *mut u8, capacity: usize) {
    (buffer.at, buffer.capacity) = (Some(data), capacity);
}
unsafe extern "C" fn set_range(buffer: &mut Buffer, from: c_int, n: c_int) {
    buffer.range = (from, n);
}
unsafe extern "C" fn data(buffer: &mut Buffer) -> *mut u8 {
    let from = buffer.range.0 as usize;
    buffer
        .at
        .unwrap_or(buffer.data.as_mut_ptr())
        .wrapping_add(from)
}
unsafe extern "C" fn capacity(buffer: &Buffer) -> usize {
    buffer.capacity
}
unsafe extern "C" fn size(buffer: &Buffer) -> usize {
    buffer.range.1 as usize
}
unsafe extern "C" fn sync_of(buffer: &Buffer) -> *mut c_void {
    std::ptr::without_provenance_mut(buffer.sync)
}
unsafe extern "C" fn set_int(data: &mut Data, key: *const c_char, value: c_int) {
    data.ints.insert(unsafe { text(key) }, value);
}
unsafe extern "C" fn set_rect(
    data: &mut Data,
    _: *const c_char,
    l: c_int,
    t: c_int,
    r: c_int,
    b: c_int,
) {
    assert_eq!((l, t), (0, 0));
    data.ints.insert("right".into(), r);
    data.ints.insert("bottom".into(), b);
}
unsafe extern "C" fn find_int(data: &Data, key: *const c_char, to: &mut c_int) -> c_int {
    let found = data.ints.get(&unsafe { text(key) });
    if let Some(&value) = found {
        *to = value;
    }
    found.is_some().into()
}
unsafe extern "C" fn find_buffer(
    data: &mut Data,
    key: *const c_char,
    to: &mut *mut c_void,
) -> c_int {
    let found = data.buffers.get_mut(&unsafe { text(key) });
    *to = found.map_or(null_mut(), Buffer::raw);
    (!to.is_null()).into()
}
static DELETED: AtomicU32 = AtomicU32::new(0);
unsafe extern "C" fn delete(_: *mut c_void) {
    DELETED.fetch_add(1, SeqCst);
}

fn find(name: &str) -> *mut c_void {
    static TABLE: [u8; 16] = [0; 16];
    match name {
        "_ZTVN5movie7DecoderE" => TABLE.as_ptr().cast_mut().cast(),
        "_ZN5movie6Buffer18SetDataAndCapacityEPvm" => set_data as *mut c_void,
        "_ZN5movie6Buffer8SetRangeEii" => set_range as *mut c_void,
        "_ZNK5movie6Buffer4DataEv" => data as *mut c_void,
        // the older name of SDK 1.3.1
        "_ZN5movie6Buffer8CapacityEv" => capacity as *mut c_void,
        "_ZNK5movie6Buffer4SizeEv" => size as *mut c_void,
        "_ZNK5movie6Buffer10GetNvnSyncEv" => sync_of as *mut c_void,
        "_ZN5movie9MediaData8SetInt32EPKci" => set_int as *mut c_void,
        "_ZN5movie9MediaData7SetRectEPKciiii" => set_rect as *mut c_void,
        "_ZNK5movie9MediaData9FindInt32EPKcPi" => find_int as *mut c_void,
        "_ZNK5movie9MediaData10FindBufferEPKcPPNS_6BufferE" => find_buffer as *mut c_void,
        "_ZN2nn2os11SignalEventEPNS0_9EventTypeE" => signal_event as *mut c_void,
        "_ZdlPv" => delete as *mut c_void,
        _ => null_mut(),
    }
}

// ---- The host ----

/// Reads this process's memory, which fails instead of faulting.
#[unsafe(no_mangle)]
unsafe extern "C" fn plat_mem_read(at: u64, to: *mut c_void, n: usize) -> c_int {
    let part = |at| libc::iovec {
        iov_base: at,
        iov_len: n,
    };
    let (from, to) = (
        part(std::ptr::with_exposed_provenance_mut(at as usize)),
        part(to),
    );
    let read = unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &from, 1, 0) };
    if read == n as isize { 0 } else { -1 }
}
static UNMAPPED: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
extern "C" fn dm_guest_unmapped(_: usize, _: usize) -> u64 {
    UNMAPPED.load(SeqCst)
}

/// A client's texture.
struct Texture {
    format: c_int,
    size: (c_int, c_int),
    pixels: Vec<u8>,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_host_write_texture(
    texture: *mut c_void,
    pixels: *const u8,
    w: c_int,
    h: c_int,
    row: usize,
    tw: *mut c_int,
    th: *mut c_int,
) -> c_int {
    let texture = unsafe { &mut *texture.cast::<Texture>() };
    if pixels.is_null() {
        unsafe { (*tw, *th) = texture.size };
        return texture.format;
    }
    texture.pixels.clear();
    for y in 0..h as usize {
        let row = unsafe { std::slice::from_raw_parts(pixels.add(y * row), w as usize * 4) };
        texture.pixels.extend(row);
    }
    texture.format
}
static SYNCS: AtomicU32 = AtomicU32::new(0);
#[unsafe(no_mangle)]
extern "C" fn nvn_host_signal_sync(_: *mut c_void) -> c_int {
    SYNCS.fetch_add(1, SeqCst);
    0
}

fn begin() -> MutexGuard<'static, ()> {
    let alone = alone();
    *lock(&GUEST) = Some(find);
    GUEST_THREADS.store(true, SeqCst);
    fake::SLOW_US.store(0, SeqCst);
    UNMAPPED.store(0, SeqCst);
    alone
}

// ---- A player ----

struct Player {
    object: Box<Object>,
    events: Box<[Event; 4]>,
    /// Its DecoderEvents.
    client: Box<[*mut c_void; 4]>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
struct Output {
    index: i32,
    time: i64,
    flags: u32,
}

const VIDEO: [c_int; 2] = [NV12, 1];
const TEXTURES: [c_int; 2] = [ABGR, TEXTURE];
const SOUND: [c_int; 2] = [PCM16, 1];

impl Player {
    fn new(kind: Kind, [format, mode]: [c_int; 2]) -> Self {
        Self::made(|object| unsafe { construct(object, kind as c_int, format, mode, 5) })
    }

    fn made(construct: impl FnOnce(&mut Object)) -> Self {
        let mut player = Self {
            object: Box::new(Object {
                table: null_mut(),
                decoder: std::ptr::without_provenance_mut(0x55),
            }),
            events: Box::default(),
            client: Box::new([null_mut(); 4]),
        };
        construct(&mut player.object);
        for (entry, event) in player.client.iter_mut().zip(player.events.iter()) {
            *entry = event.at();
        }
        player
    }

    fn this(&mut self) -> This<'_> {
        Some(&mut self.object)
    }
    fn host(&mut self) -> &'static Decoder {
        unsafe { &*self.object.decoder }
    }
    /// Registers its events, configures and starts.
    fn started(mut self, mut data: Data) -> Self {
        unsafe {
            let events = self.client.as_mut_ptr();
            assert_eq!(register_client_events(self.this(), events), OK);
            assert_eq!(configure(self.this(), data.raw()), OK);
            assert_eq!(start(self.this()), OK);
        }
        self
    }
    fn signals(&self, event: usize) -> u32 {
        self.events[event].signals.load(SeqCst)
    }

    fn acquire_input(&mut self) -> Option<i32> {
        let (mut index, mut left) = (7, 7);
        let result = unsafe { acquire_input(self.this(), &mut index, &mut left) };
        match result {
            OK => Some(index),
            _ => {
                assert_eq!((result, index, left), (NO_INPUT, -1, 0));
                None
            }
        }
    }
    fn fill(&mut self, index: i32, packet: &[u8]) {
        let mut buffer = Buffer::default();
        assert_eq!(unsafe { get_input(self.this(), index, buffer.raw()) }, OK);
        assert_eq!(
            (buffer.capacity, buffer.range),
            (INPUT_SIZE, (0, INPUT_SIZE as i32))
        );
        let to = buffer.at.unwrap();
        unsafe { copy_nonoverlapping(packet.as_ptr(), to.add(3), packet.len()) };
    }
    fn send_at(&mut self, index: i32, n: usize, time: i64, flags: u32) -> c_int {
        unsafe { send(self.this(), index, 3, n as c_int, time, flags) }
    }
    /// Waits for an input and sends a packet in it.
    fn send(&mut self, packet: &[u8], time: i64, flags: u32) {
        let mut index = None;
        for _ in 0..5000 {
            index = self.acquire_input();
            if index.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let index = index.expect("an input");
        self.fill(index, packet);
        assert_eq!(self.send_at(index, packet.len(), time, flags), OK);
    }

    fn acquire_output(&mut self) -> Option<Output> {
        let (mut index, mut time, mut flags, mut left) = (7, 7, 7, 7);
        let result =
            unsafe { acquire_output(self.this(), &mut index, &mut time, &mut flags, &mut left) };
        if result != OK {
            assert_eq!((result, index, left), (NO_OUTPUT, -1, 0));
            return None;
        }
        Some(Output { index, time, flags })
    }
    fn output(&mut self) -> Output {
        for _ in 0..5000 {
            if let Some(output) = self.acquire_output() {
                return output;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("no output");
    }
    fn picture(&mut self, index: i32, buffer: &mut Buffer) -> c_int {
        unsafe { get_output(self.this(), index, buffer.raw()) }
    }
    fn release(&mut self, index: i32) {
        assert_eq!(unsafe { release_output(self.this(), index) }, OK);
    }
    /// The first luma of an output, which goes back.
    fn show(&mut self, output: Output) -> u8 {
        let mut buffer = Buffer::of(16 * 16 * 3 / 2);
        assert_eq!(self.picture(output.index, &mut buffer), OK);
        assert_eq!(buffer.range, (0, 384));
        assert!(buffer.data[256..].iter().all(|&v| v == 128));
        self.release(output.index);
        buffer.data[0]
    }
    fn ints(&mut self) -> HashMap<String, i32> {
        let mut data = Data::default();
        assert_eq!(unsafe { output_format(self.this(), data.raw()) }, OK);
        data.ints
    }
    fn destroy(&mut self) {
        unsafe { destroy(self.this()) };
        assert!(self.object.decoder.is_null());
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.destroy();
        assert_eq!(fake::OPEN.load(SeqCst) + sound::OPEN.load(SeqCst), 0);
    }
}

/// A 16x16 stream.
fn small() -> Data {
    let ints = [("width", 16), ("height", 16)];
    Data {
        ints: ints.map(|(key, value)| (key.into(), value)).into(),
        buffers: HashMap::new(),
    }
}
const fn picture(luma: u8) -> [u8; 4] {
    [16, 16, luma, 1]
}

#[test]
fn a_movie_from_start_to_end() {
    let _alone = begin();
    for kind in [Kind::Vp8, Kind::Vp9] {
        let mut player = Player::new(kind, VIDEO).started(small());
        wait_for("the input event", || player.signals(INPUT) == 1);
        let mut times = vec![];
        // more packets than inputs, more than output slots in all
        for n in 0..40u8 {
            player.send(
                &picture(n),
                i64::from(n) * 1000,
                if n == 39 { END } else { 1 },
            );
            while let Some(output) = player.acquire_output() {
                assert_eq!(player.show(output), (output.time / 1000) as u8);
                times.push(output);
            }
        }
        while times.last().is_none_or(|last| last.flags != END) {
            let output = player.output();
            assert_eq!(player.show(output), (output.time / 1000) as u8);
            times.push(output);
        }
        assert!(
            times
                .iter()
                .enumerate()
                .all(|(n, output)| output.time == n as i64 * 1000)
        );
        assert_eq!(times.len(), 40);
        assert_eq!(player.signals(FORMAT), 1);
        wait_for("the output events", || player.signals(OUTPUT) >= 1);
        // no input after the end until Flush / Stop, and none is announced
        assert_eq!(player.acquire_input(), None);
        assert_eq!(unsafe { flush(player.this()) }, OK);
        player.send(&picture(77), 5, 0);
        let output = player.output();
        assert_eq!((player.show(output), output.time), (77, 5));
        // after Stop nothing comes out, and no input goes in
        assert_eq!(unsafe { stop(player.this()) }, OK);
        assert_eq!(fake::OPEN.load(SeqCst), 0);
        assert!(player.acquire_input().is_none() && player.acquire_output().is_none());
    }
}

/// The client that takes no output holds its input back too: with every slot full, packets wait and their inputs stay away.
#[test]
fn a_client_that_holds_every_output() {
    let _alone = begin();
    let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
    for n in 0..16 + 4 {
        player.send(&picture(n), n.into(), 0);
    }
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(player.acquire_input(), None);
    let first = player.output();
    assert_eq!(player.show(first), 0);
    let host = player.host();
    wait_for("an input", || !host.queues.lock().free.is_empty());
    for n in 1..20 {
        let output = player.output();
        assert_eq!(player.show(output), n);
    }
    // an output that is not held is left alone
    player.release(first.index);
    assert_eq!(player.acquire_output(), None);
    // hidden pictures and packets that cannot be read give no output; the last of two pictures does; another size is padded
    for packet in [&[1, 1, 1, 0][..], &[1, 2, 3, 4, 5], &[], &[16, 16, 50, 2]] {
        player.send(packet, 9, 0);
    }
    let output = player.output();
    assert_eq!(player.show(output), 50);
    player.send(&[8, 8, 60, 1], 10, 0);
    let output = player.output();
    let mut buffer = Buffer::of(384);
    assert_eq!(player.picture(output.index, &mut buffer), OK);
    assert_eq!(
        [buffer.data[0], buffer.data[8], buffer.data[8 * 16]],
        [60, 16, 16]
    );
}

/// The size the first packet gives, at the end of its input buffer; as with any stream that gives none, 1920x1080.
#[test]
fn sizes_of_key_frames() {
    let _alone = begin();
    // profile 0, 80x45; 320x180
    let vp9 = [0x82, 0x49, 0x83, 0x42, 0x00, 0x04, 0xf0, 0x02, 0xcf, 0x00];
    let vp8 = [0xf0, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xb4, 0x00];
    let cases = [
        (Kind::Vp9, &vp9[..], (80, 45)),
        (Kind::Vp9, &vp9[..8], (1920, 1080)),
        (Kind::Vp9, &vp9[..1], (1920, 1080)),
        (Kind::Vp8, &vp8, (320, 180)),
        (Kind::Vp8, &vp8[..9], (1920, 1080)),
    ];
    for (kind, packet, (w, h)) in cases {
        let mut player = Player::new(kind, VIDEO).started(Data::default());
        assert_eq!(player.ints()["width"], 1920);
        player.send(packet, 0, 0);
        let ints = player.ints();
        for (key, value) in [
            ("width", w),
            ("height", h),
            ("right", w - 1),
            ("bottom", h - 1),
            ("stride", w),
            ("slice-height", h),
            ("nv12-y-stride", w),
            ("nv12-y-offset", 0),
            ("nv12-uv-offset", w * h),
            ("nv12-uv-stride", w),
            ("nv12-width", w),
            ("nv12-height", h),
            ("nv12-colorspace", 1),
        ] {
            assert_eq!(ints[key], value, "{key}");
        }
        let (mut size, mut mode) = (0, 0);
        assert_eq!(
            unsafe { buffer_size(player.this(), &mut size, &mut mode) },
            OK
        );
        assert_eq!((size, mode), (w * h * 3 / 2, 1));
    }
}

/// Inputs across a flush: one the client held may still be sent, and is not handed out meanwhile; after a while it is.
#[test]
fn inputs_across_a_flush() {
    let _alone = begin();
    let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
    let held = [
        player.acquire_input().unwrap(),
        player.acquire_input().unwrap(),
    ];
    assert_eq!(unsafe { flush(player.this()) }, OK);
    let others = [
        player.acquire_input().unwrap(),
        player.acquire_input().unwrap(),
    ];
    assert!(others.iter().all(|i| !held.contains(i)));
    let before = player.signals(INPUT);
    assert_eq!(player.acquire_input(), None);
    player.fill(held[0], &picture(5));
    assert_eq!(player.send_at(held[0], 4, 1, 0), OK);
    let output = player.output();
    assert_eq!(player.show(output), 5);
    // the abandoned one comes back, announced
    wait_for("the input event", || player.signals(INPUT) > before + 1);
    std::thread::sleep(Duration::from_millis(250));
    let mut again = vec![];
    again.extend(player.acquire_input());
    again.extend(player.acquire_input());
    again.sort();
    assert_eq!(again, {
        let mut all = held;
        all.sort();
        all
    });
    // arguments that cannot be
    unsafe {
        let mut n = 0;
        assert_eq!(
            acquire_input(player.this(), null_mut(), &mut n),
            BAD_ARGUMENT
        );
        assert_eq!(
            get_input(player.this(), 4, Buffer::default().raw()),
            BAD_ARGUMENT
        );
        assert_eq!(get_input(player.this(), 0, null_mut()), BAD_ARGUMENT);
        assert_eq!(send(player.this(), 0, -1, 4, 0, 0), BAD_ARGUMENT);
        assert_eq!(
            send(player.this(), 0, 1, INPUT_SIZE as i32, 0, 0),
            BAD_ARGUMENT
        );
        assert_eq!(release_output(player.this(), 16), BAD_ARGUMENT);
        assert_eq!(
            get_output(player.this(), -1, Buffer::default().raw()),
            BAD_ARGUMENT
        );
    }
}

/// Tied Together submits every input it holds as the end: one is, the others come back without a decode or a signal. And the same index twice.
#[test]
fn packets_after_the_end() {
    let _alone = begin();
    let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
    wait_for("the start's event", || player.signals(INPUT) == 1);
    let inputs: Vec<i32> = (0..4).map(|_| player.acquire_input().unwrap()).collect();
    fake::SLOW_US.store(20_000, SeqCst);
    player.fill(inputs[0], &picture(1));
    player.fill(inputs[1], &picture(2));
    assert_eq!(player.send_at(inputs[0], 4, 1, 0), OK);
    assert_eq!(player.send_at(inputs[1], 4, 2, 0), OK);
    assert_eq!(
        player.send_at(inputs[1], 4, 2, 0),
        BAD_ARGUMENT,
        "still queued"
    );
    // the whole buffer as its length, and a time below 0: no data (Monster Hunter Rise)
    assert_eq!(
        unsafe { send(player.this(), inputs[2], 0, INPUT_SIZE as i32, -1, END) },
        OK
    );
    assert_eq!(player.send_at(inputs[3], 0, 0, END), OK);
    assert_eq!(
        player.send_at(inputs[3], 0, 0, END),
        BAD_ARGUMENT,
        "it was returned"
    );
    let outputs = [player.output(), player.output(), player.output()];
    assert_eq!(
        outputs.map(|o| (o.time, o.flags)),
        [(1, 0), (2, 0), (-1, END)]
    );
    // the end's output has no picture: a black frame
    let mut buffer = Buffer::of(384);
    assert_eq!(player.picture(outputs[2].index, &mut buffer), OK);
    assert!(buffer.data[..256] == [16; 256] && buffer.data[256..] == [128; 128]);
    std::thread::sleep(Duration::from_millis(10));
    assert_eq!((player.signals(INPUT), player.acquire_output()), (1, None));
}

/// A client's buffer that says less than a frame is written whole when its memory is there (Dying Light), else refused; a read offset is reset.
#[test]
fn small_output_buffers() {
    let _alone = begin();
    let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
    player.send(&picture(30), 0, 0);
    let output = player.output();
    let mut buffer = Buffer::of(384);
    (buffer.capacity, buffer.range) = (8, (100, 1));
    UNMAPPED.store(1, SeqCst);
    assert_eq!(player.picture(output.index, &mut buffer), BAD_ARGUMENT);
    assert!(buffer.data == [9; 384] && buffer.range == (0, 0));
    UNMAPPED.store(0, SeqCst);
    buffer.range = (100, 1);
    let mut data = Data::default();
    let result =
        unsafe { get_output_and_format(player.this(), output.index, buffer.raw(), data.raw()) };
    assert_eq!(
        (result, data.ints["width"], buffer.range),
        (OK, 16, (0, 384))
    );
    assert!(buffer.data[..256] == [30; 256] && buffer.data[256..] == [128; 128]);
}

/// Pictures into the client's texture, in its order of the colours. A client that never releases gets its slots back at the next picture; one that
/// does keeps them until then.
#[test]
fn textures() {
    let _alone = begin();
    let mut player = Player::new(Kind::Vp9, TEXTURES).started(small());
    let texture = |format| Texture {
        format,
        size: (16, 8),
        pixels: vec![],
    };
    let show = |player: &mut Player, output: Output, format| {
        let mut texture = texture(format);
        let mut buffer = Buffer {
            at: Some(std::ptr::from_mut(&mut texture).cast()),
            capacity: 8,
            sync: 0x10,
            ..Buffer::default()
        };
        assert_eq!(player.picture(output.index, &mut buffer), OK);
        texture.pixels
    };
    let syncs = SYNCS.load(SeqCst);
    let mut before = None;
    for n in 0..40u8 {
        player.send(&picture(81), n.into(), 0);
        let output = player.output();
        assert_eq!(output.time, i64::from(n), "never releases one");
        assert_ne!(before.replace(output.index), Some(output.index));
        let pixels = show(&mut player, output, 0x25);
        assert_eq!(pixels, [76, 76, 76, 255].repeat(16 * 8));
    }
    assert_eq!(SYNCS.load(SeqCst), syncs + 40);
    // red and blue change places in a copy: the same picture again is as it was
    player.host().pictures[before.unwrap() as usize].lock()[..4].copy_from_slice(&[1, 2, 3, 4]);
    let last = Output {
        index: before.unwrap(),
        time: 0,
        flags: 0,
    };
    assert_eq!(show(&mut player, last, 0x9a)[..4], [3, 2, 1, 4]);
    assert_eq!(show(&mut player, last, 0x25)[..4], [1, 2, 3, 4]);
    // this client releases what it rendered: from then on its slots wait for it
    player.release(last.index);
    let mut held = vec![];
    for n in 0..3 {
        player.send(&picture(90 + n), 0, 0);
        let output = player.output();
        show(&mut player, output, 0x25);
        held.push(output.index);
    }
    let used = |player: &mut Player| {
        player
            .host()
            .queues
            .lock()
            .slots
            .iter()
            .filter(|s| s.used)
            .count()
    };
    assert_eq!(used(&mut player), 3);
    held.into_iter().for_each(|i| player.release(i));
    assert_eq!(used(&mut player), 0);
    // no picture: the texture keeps its last frame
    player.send(&[], 0, END);
    let output = player.output();
    assert!(show(&mut player, output, 0x25).is_empty());
    let mut buffer = Buffer::of(4);
    assert_eq!(player.picture(output.index, &mut buffer), BAD_ARGUMENT);
}

fn unit(sps: &Sps, kind: Slice, n: u32) -> Vec<u8> {
    let start = [0, 0, 0, 1];
    let mut unit = vec![];
    if kind == Slice::Idr {
        unit.extend([&start[..], &sps.nal(), &start, &pps(0, 0, false)].concat());
    }
    unit.extend([&start[..], &sps.slice(kind, n, 2 * n, 0)].concat());
    unit
}

/// H.264: pictures leave without a packet of their own, by their times; at the end each one as a frame, then an output with the flag and no picture.
#[test]
fn h264_and_its_last_pictures() {
    let _alone = begin();
    let mut player = Player::new(Kind::Avc, VIDEO).started(small());
    for n in 0..12 {
        let kind = if n == 0 { Slice::Idr } else { Slice::Reference };
        player.send(&unit(&MENU, kind, n), i64::from(n) * 100, 0);
    }
    player.send(&[], 1200, END);
    let mut outputs = vec![];
    while outputs.last().is_none_or(|last: &Output| last.flags != END) {
        let output = player.output();
        let mut buffer = Buffer::of(384);
        assert_eq!(player.picture(output.index, &mut buffer), OK);
        player.release(output.index);
        outputs.push(output);
    }
    let times: Vec<_> = outputs.iter().map(|o| o.time).collect();
    assert_eq!(times, (0..=12).map(|n| n * 100).collect::<Vec<_>>());
    assert!(outputs[..12].iter().all(|o| o.flags == 0));
}

/// What nv12-colorspace says of an H.264 stream: the SPS of Configure before any packet, else the first packet's; the next one's with its picture.
#[test]
fn the_colour_space_of_h264() {
    let _alone = begin();
    // 16x16 Baseline whose VUI declares BT.2020, full range
    let wide = [
        0, 0, 0, 1, 0x67, 66, 0, 30, 0xda, 0x7a, 0x6e, 0x12, 0x02, 0x12, 0x80,
    ];
    let mut player = Player::new(Kind::Avc, VIDEO);
    let says = |player: &mut Player| player.ints()["nv12-colorspace"];
    assert_eq!(says(&mut player), 1, "no decoder yet");
    let set = |player: &mut Player, data: Data| {
        let mut data = data;
        assert_eq!(unsafe { configure(player.this(), data.raw()) }, OK);
    };
    set(&mut player, small().bytes("csd-0", &wide));
    assert_eq!(says(&mut player), 5);
    let record = [&[1, 66, 0, 30, 0xff, 0xe1, 0, 11], &wide[4..], &[0]].concat();
    set(&mut player, small().bytes("avcc", &record));
    assert_eq!(says(&mut player), 5);
    assert_eq!(unsafe { stop(player.this()) }, OK);
    set(&mut player, small());
    assert_eq!(says(&mut player), 1, "a new stream without one");
    assert_eq!(unsafe { start(player.this()) }, OK);
    player.send(&wide, 0, 0);
    let host = player.host();
    wait_for("the first packet's", || host.colour.load(SeqCst) == 5);
    // the profile's key goes before the stream's
    NV12_COLORSPACE.store(3, SeqCst);
    assert_eq!(says(&mut player), 3);
    NV12_COLORSPACE.store(0, SeqCst);
}

/// Vorbis on the caller's thread: samples as the windows say, again after a Flush, two in a row too; and a client's buffer that is too small.
#[test]
fn the_sound_of_a_movie() {
    let _alone = begin();
    let data = Data::default().bytes("csd-0", sound::HEADERS[0]);
    let mut player =
        Player::new(Kind::Vorbis, SOUND).started(data.bytes("csd-1", sound::HEADERS[1]));
    assert_eq!(player.ints()["sample-rate"], 48000);
    let (mut size, mut mode) = (0, 0);
    assert_eq!(
        unsafe { buffer_size(player.this(), &mut size, &mut mode) },
        OK
    );
    assert_eq!((size, mode), (PCM_SIZE as i32, 1));
    for _ in 0..3 {
        player.send(&sound::sound(true, true), 0, 0);
        assert_eq!(player.acquire_output(), None, "the first packet gives none");
        for n in 1..70 {
            player.send(&sound::sound(true, true), n, 0);
            let output = player.acquire_output().expect("its samples are there");
            let mut buffer = Buffer::of(500);
            assert_eq!(player.picture(output.index, &mut buffer), BAD_ARGUMENT);
            let mut buffer = Buffer::of(512);
            assert_eq!(player.picture(output.index, &mut buffer), OK);
            assert_eq!((output.time, buffer.range), (n, (0, 512)));
            assert_eq!(buffer.data[..4], [255, 31, 1, 192]);
            player.release(output.index);
        }
        assert_eq!(player.ints()["channel-count"], 2);
        assert_eq!(unsafe { flush(player.this()) }, OK);
        assert_eq!(unsafe { flush(player.this()) }, OK);
    }
    assert!(player.signals(INPUT) >= 210 && player.signals(OUTPUT) == 207);
    // an end without data: an empty output
    player.send(&[], 1, END);
    let output = player.acquire_output().unwrap();
    let mut buffer = Buffer::of(4);
    assert_eq!(player.picture(output.index, &mut buffer), OK);
    assert_eq!((output.flags, buffer.range), (END, (0, 0)));
}

/// AAC: the size of one frame, twice as long with SBR (an object type of 5 or 29). A computer has no decoder: silence, and the inputs come back.
#[test]
fn aac_frames() {
    let _alone = begin();
    for (config, channels, bytes) in [
        (0x12, 2, 4096),
        (0x2b, 2, 8192),
        (0xeb, 1, 4096),
        (0x12, 0, PCM_SIZE as i32),
    ] {
        let mut data = Data::default().bytes("csd-0", &[config, 0x10]);
        data.ints.insert("channel-count".into(), channels);
        let mut player = Player::new(Kind::Aac, SOUND).started(data);
        let (mut size, mut mode) = (0, 0);
        assert_eq!(
            unsafe { buffer_size(player.this(), &mut size, &mut mode) },
            OK
        );
        assert_eq!(size, bytes);
        for n in 0..10 {
            player.send(&[1, 2, 3], n, 0);
        }
        assert_eq!(player.acquire_output(), None);
    }
}

/// The client's events are read when they are signalled; one that is not an event (any longer) gives its place to the one at registration.
#[test]
fn events_that_are_not_there_yet() {
    let _alone = begin();
    let mut player = Player::new(Kind::Vp9, VIDEO);
    let good = *player.client;
    // DRAGON QUEST XI S registers its struct before it fills it
    *player.client = [0, 0xe_0000_0010, 5, 0].map(std::ptr::without_provenance_mut);
    let host = player.host();
    let events = player.client.as_mut_ptr();
    unsafe { register_client_events(player.this(), events) };
    (0..4).for_each(|event| host.signal(event));
    assert!((0..4).all(|event| player.signals(event) == 0));
    *player.client = good;
    host.signal(INPUT);
    assert_eq!(player.signals(INPUT), 1);
    // Metroid Dread's was overwritten
    unsafe { register_client_events(player.this(), events) };
    player.client[INPUT] = std::ptr::without_provenance_mut(0x1_0000_0008);
    host.signal(INPUT);
    assert_eq!(player.signals(INPUT), 2);
    host.client
        .store(std::ptr::without_provenance_mut(16), SeqCst);
    host.signal(INPUT);
    assert_eq!(player.signals(INPUT), 3);
}

/// Constructors of every SDK, and what the host has no decoder for: every method fails as without an implementation object.
#[test]
fn constructors() {
    let _alone = begin();
    let mut third = Player::made(|object| unsafe { construct_3(object, 3, 3) });
    let (mut size, mut alignment) = (0, 0);
    assert_eq!(
        unsafe { buffer_size(third.this(), &mut size, &mut alignment) },
        OK
    );
    assert_eq!((size, alignment), (1920 * 1080 * 3 / 2, 0x20));
    let mut fourth = Player::made(|object| unsafe { construct_4(object, 2, ABGR, TEXTURE) });
    assert!(fourth.host().rgba && fourth.host().second_size() == TEXTURE);
    for (kind, format, mode) in [
        (0, NV12, 1),
        (6, NV12, 1),
        (3, ABGR, 1),
        (5, NV12, 1),
        (1, PCM16, 1),
    ] {
        let mut none = Player::made(|object| unsafe { construct(object, kind, format, mode, 0) });
        assert!(!none.object.table.is_null() && none.object.decoder.is_null());
        let mut n = 0;
        unsafe {
            assert_eq!(configure(none.this(), null_mut()), NONE);
            assert_eq!(start(none.this()), START_NONE);
            assert_eq!(stop(none.this()), STOP_NONE);
            assert_eq!(flush(none.this()), NONE);
            assert_eq!(acquire_input(none.this(), &mut n, &mut n), NONE);
            assert_eq!(get_output(None, 0, null_mut()), NONE);
            assert_eq!(last_error(null_mut()), OK);
        }
    }
    let deleted = DELETED.load(SeqCst);
    unsafe { destroy_and_delete(&raw mut *fourth.object) };
    assert_eq!(DELETED.load(SeqCst), deleted + 1);
}

/// A video picture handed out raises the frame step's movie signal for half a second; a sound does not, and Stop ends it.
#[test]
fn the_movie_signal() {
    let _alone = begin();
    LAST_PICTURE.store(0, SeqCst);
    let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
    assert_eq!(dm_movie_playing(), 0);
    player.send(&picture(1), 0, 0);
    player.output();
    let last = LAST_PICTURE.load(SeqCst);
    assert!(playing_at(last + PLAYING_NS - 1) && !playing_at(last + PLAYING_NS));
    assert_eq!(player.acquire_output(), None);
    assert_eq!(
        LAST_PICTURE.load(SeqCst),
        last,
        "nothing handed out: not renewed"
    );
    assert_eq!(unsafe { stop(player.this()) }, OK);
    assert_eq!(dm_movie_playing(), 0);
}

/// Mario Strikers' owner stops and destroys the player while its worker feeds it and the decoder decodes: every order of the two, no event after
/// Stop, and nothing left of the decoder.
#[test]
fn a_decoder_that_goes_while_it_decodes() {
    let _alone = begin();
    for round in 0..60u64 {
        fake::SLOW_US.store(round % 7 * 150, SeqCst);
        let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
        for n in 0..4 {
            player.send(
                &picture(n),
                n.into(),
                if round % 5 == 0 && n == 3 { END } else { 0 },
            );
        }
        std::thread::sleep(Duration::from_micros(round % 11 * 100));
        match round % 3 {
            0 => {
                assert_eq!(unsafe { stop(player.this()) }, OK);
                let signals = [player.signals(INPUT), player.signals(OUTPUT)];
                std::thread::sleep(Duration::from_millis(3));
                assert_eq!(signals, [player.signals(INPUT), player.signals(OUTPUT)]);
            }
            1 => {
                assert_eq!(unsafe { flush(player.this()) }, OK);
                player.send(&picture(99), 99, 0);
                let output = player.output();
                assert_eq!(
                    (player.show(output), output.time),
                    (99, 99),
                    "none of the old ones"
                );
            }
            _ => {}
        }
        player.destroy();
        let signals = [player.signals(INPUT), player.signals(OUTPUT)];
        std::thread::sleep(Duration::from_millis(1));
        assert_eq!(signals, [player.signals(INPUT), player.signals(OUTPUT)]);
    }
    // a slot's picture stays readable after a flush, while the decoder fills the slot again
    fake::SLOW_US.store(0, SeqCst);
    let mut player = Player::new(Kind::Vp9, VIDEO).started(small());
    for n in 0..100u8 {
        player.send(&picture(n), n.into(), 0);
        let output = player.output();
        assert_eq!(unsafe { flush(player.this()) }, OK);
        player.send(&picture(200), 200, 0);
        let mut buffer = Buffer::of(384);
        assert_eq!(player.picture(output.index, &mut buffer), OK);
        assert!(
            buffer.data[..256] == [n; 256]
                || buffer.data[..256] == [200; 256]
                || buffer.data[..256] == [16; 256]
        );
        let output = player.output();
        assert_eq!(player.show(output), 200);
        assert_eq!(unsafe { flush(player.this()) }, OK);
    }
}

/// Every hook of the table is one of the stubs that run on the big stack. Off Android a stub is its hook, so this reads the source.
#[test]
fn every_hook_runs_on_the_big_stack() {
    let source = include_str!("../movie.rs");
    let stubs = source.split_once("on_big_stack! {").unwrap().1;
    let (stubs, table) = stubs.split_once("takeovers! {").unwrap();
    let hooks: Vec<_> = table.split("=>").skip(1).collect();
    assert_eq!(hooks.len(), 25);
    for hook in hooks {
        let hook = hook.split(',').next().unwrap().trim();
        assert!(
            hook.ends_with("_stub") && stubs.contains(&format!("    {hook} \"")),
            "{hook}"
        );
    }
}
