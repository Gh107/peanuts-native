// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's C implementation in engine/host/hle_audio.c.
//! SDK 21's OutputStream (Xenoblade Chronicles 2's Switch 2 Edition, SDK 21.4.4): frames written by the game instead of buffers it owns.
//! Each write becomes one 16-bit interleaved block on an AudioOut of the host's. And its InputStream, which never opens: the host has no
//! microphone.

use super::super::native::HostMutex;
use super::super::{die, from_call_site, from_call_site_on_big_stack, takeovers};
use super::{
    Block, FORMAT_PCM16, MOST_CHANNELS, OUTPUTS, Output, PLACES, RATE, RES_FAIL, RES_OK, append,
    close, fails, hle_signal_system_event, none, nothing, objmap_del, objmap_get, objmap_put, open,
    output, set_volume, start, stop_playing, write_name,
};
use rt_config::log::log;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// GetOutputStreamState's.
pub(super) const NOT_OPEN: i32 = 0;
pub(super) const STREAM_STOPPED: i32 = 1;
pub(super) const STREAM_STARTED: i32 = 2;
/// StreamFormat's sample formats.
pub(super) const FLOAT: i32 = 5;
const PCM16: i32 = 2;
const DEVICE: &std::ffi::CStr = c"AudioVirtualOutput";

/// A stream's blocks on the output, and their frames.
#[derive(Default)]
struct Queued {
    frames: i32,
    blocks: usize,
}

struct Stream {
    /// The AudioOut's object: the output writes its first 16 bytes.
    key: [u64; 8],
    channels: i32,
    float: bool,
    /// In frames.
    capacity: i32,
    state: AtomicI32,
    queued: HostMutex<Queued>,
}

/// One write; the output gets the address of `block`, the first field.
#[repr(C)]
pub(super) struct Written {
    pub block: Block,
    frames: i32,
    pub samples: Vec<i16>,
}

fn find<'a>(object: *const c_void) -> Option<&'a Stream> {
    // SAFETY: null or the stream `open_stream` put there, until the game closes it.
    unsafe { objmap_get(object).cast::<Stream>().as_ref() }
}

fn stream<'a>(object: *const c_void) -> &'a Stream {
    find(object).unwrap_or_else(|| {
        die(format_args!(
            "OutputStream {object:p} was not opened by the host"
        ))
    })
}

impl Stream {
    fn key(&self) -> *mut c_void {
        self.key.as_ptr().cast_mut().cast()
    }

    fn output(&self) -> &Output {
        output(self.key())
    }

    /// Frees the blocks the output played.
    fn reclaim(&self, queued: &mut Queued) {
        loop {
            let block = self.output().take_released();
            if block.is_null() {
                return;
            }
            // SAFETY: only `write` appends here, and it gave this box away.
            let written = unsafe { Box::from_raw(block.cast::<Written>()) };
            queued.frames -= written.frames;
            queued.blocks -= 1;
        }
    }

    fn free_frames(&self, queued: &Queued) -> i32 {
        if queued.blocks >= PLACES - 1 {
            0
        } else {
            (self.capacity - queued.frames).max(0)
        }
    }
}

unsafe extern "C" fn default_device(name: *mut c_char) {
    // SAFETY: the game's AudioDeviceName, 256 bytes.
    unsafe { write_name(name, DEVICE) };
}

unsafe extern "C" fn properties(properties: *mut c_char, device: *const c_char) -> u32 {
    if properties.is_null() || device.is_null() {
        return RES_FAIL;
    }
    // SAFETY: the game's VirtualDeviceProperties (0x10c bytes) and AudioDeviceName (256 bytes).
    unsafe {
        let name = DEVICE.to_bytes();
        let theirs = std::slice::from_raw_parts(device.cast::<u8>(), name.len());
        if theirs != name {
            return RES_FAIL;
        }
        properties.write_bytes(0, 0x10c);
        properties.copy_from_nonoverlapping(device, 0x100);
    }
    RES_OK
}

/// `format` is a StreamFormat: sample format, channels, rate.
unsafe fn open_stream(
    object: *mut c_void,
    event: *mut c_void,
    format: *const [i32; 3],
    frames: c_int,
    from: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    let [format, channels, rate] = unsafe { *format };
    if ![FLOAT, PCM16].contains(&format) {
        log(format_args!(
            "[RED] OutputStream sample format {format}: not supported, the open fails"
        ));
        return RES_FAIL;
    }
    if rate != 0 && rate != RATE {
        log(format_args!(
            "[RED] OutputStream sample rate {rate}: not supported (48 kHz only), the open fails"
        ));
        return RES_FAIL;
    }
    if !(1..=MOST_CHANNELS as i32).contains(&channels) {
        log(format_args!(
            "[RED] OutputStream channel count {channels}: not supported (1 to {MOST_CHANNELS}), the open fails"
        ));
        return RES_FAIL;
    }
    if frames <= 0 {
        return RES_FAIL;
    }
    let stream = Box::into_raw(Box::new(Stream {
        key: [0; 8],
        channels,
        float: format == FLOAT,
        capacity: frames,
        state: AtomicI32::new(STREAM_STOPPED),
        queued: HostMutex::default(),
    }));
    let parameter = [RATE, channels];
    // SAFETY: the stream's own object, and the game's event.
    unsafe {
        let key = (&raw mut (*stream).key).cast();
        let name = c"OutputStream".as_ptr();
        let result = open(key, event, name, parameter.as_ptr().cast(), from);
        if result != RES_OK {
            drop(Box::from_raw(stream));
            return result;
        }
    }
    objmap_put(object, stream.cast());
    RES_OK
}

/// The last argument, the flags, is on the stack; the call site comes back through the big stack's entry.
unsafe extern "C" fn open_flags(
    object: *mut c_void,
    event: *mut c_void,
    _work: *mut c_void,
    _size: usize,
    _device: *const c_char,
    format: *const [i32; 3],
    frames: c_int,
    from: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    unsafe { open_stream(object, event, format, frames, from) }
}

/// Without an event the game polls.
unsafe extern "C" fn open_without_event(
    object: *mut c_void,
    _work: *mut c_void,
    _size: usize,
    _device: *const c_char,
    format: *const [i32; 3],
    frames: c_int,
    _flags: u32,
    from: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    unsafe { open_stream(object, null_mut(), format, frames, from) }
}

extern "C" fn stop(object: *mut c_void, from: *const c_void) {
    let stream = stream(object);
    stop_playing(stream.key(), from);
    stream.state.store(STREAM_STOPPED, Relaxed);
}

/// Drops the frames not played yet.
extern "C" fn purge(object: *mut c_void) {
    let stream = stream(object);
    {
        let _outputs = OUTPUTS.lock();
        stream.output().release_pending();
    }
    stream.reclaim(&mut stream.queued.lock());
}

unsafe extern "C" fn close_stream(object: *mut c_void, from: *const c_void) {
    let Some(stream) = find(object) else { return };
    stop_playing(stream.key(), null());
    stream.reclaim(&mut stream.queued.lock());
    // SAFETY: the stream's own output, then the stream, which the game does not use after its Close.
    unsafe {
        close(stream.key(), from);
        drop(Box::from_raw(objmap_del(object).cast::<Stream>()));
    }
}

extern "C" fn state(object: *const c_void) -> c_int {
    find(object).map_or(NOT_OPEN, |stream| stream.state.load(Relaxed))
}

/// The capacity less the frames queued.
extern "C" fn free_frames(object: *const c_void) -> c_int {
    let stream = stream(object);
    let mut queued = stream.queued.lock();
    stream.reclaim(&mut queued);
    stream.free_frames(&queued)
}

/// Signals the event when there is room: a game may wait for it before its first write (eFootball Kick-Off! starts three empty streams so).
extern "C" fn start_stream(object: *mut c_void, from: *const c_void) -> u32 {
    let stream = stream(object);
    let room = stream.state.load(Relaxed) != STREAM_STARTED && free_frames(object) > 0;
    stream.state.store(STREAM_STARTED, Relaxed);
    let event = stream.output().event;
    if room && !event.is_null() {
        // SAFETY: the game's event.
        unsafe { hle_signal_system_event(event) };
    }
    start(stream.key(), from)
}

unsafe extern "C" fn start_streams(
    objects: *const *mut c_void,
    n: c_int,
    from: *const c_void,
) -> u32 {
    for i in 0..n.max(0) as usize {
        // SAFETY: the game's array of `n` streams.
        start_stream(unsafe { *objects.add(i) }, from);
    }
    RES_OK
}

unsafe extern "C" fn write(object: *mut c_void, data: *const c_void, frames: c_int) -> c_int {
    let stream = stream(object);
    if frames <= 0 || data.is_null() {
        return 0;
    }
    let mut queued = stream.queued.lock();
    stream.reclaim(&mut queued);
    if queued.blocks >= PLACES - 1 || frames > stream.capacity - queued.frames {
        return 0;
    }
    let n = frames as usize * stream.channels as usize;
    // SAFETY: the game's `frames` frames of its format, interleaved.
    let mut samples: Vec<i16> = unsafe {
        if stream.float {
            let from = std::slice::from_raw_parts(data.cast::<f32>(), n);
            // the cast clamps
            from.iter().map(|v| (v * 32767.0) as i16).collect()
        } else {
            std::slice::from_raw_parts(data.cast::<i16>(), n).to_vec()
        }
    };
    let size = 2 * n as u64;
    let written = Box::into_raw(Box::new(Written {
        block: Block {
            data: samples.as_mut_ptr().cast(),
            capacity: size,
            size,
        },
        frames,
        samples,
    }));
    // SAFETY: the box comes back through `reclaim`, or here when the output has no place for it.
    unsafe {
        if append(stream.key(), written.cast()) == 0 {
            drop(Box::from_raw(written));
            return 0;
        }
    }
    queued.frames += frames;
    queued.blocks += 1;
    frames
}

/// The AudioOut's volume, without the fade.
extern "C" fn set_gain(object: *mut c_void, gain: f32, _fade: i64) {
    set_volume(stream(object).key(), gain);
}

/// Written and not yet played.
extern "C" fn filled_frames(object: *const c_void) -> c_int {
    let stream = stream(object);
    let mut queued = stream.queued.lock();
    stream.reclaim(&mut queued);
    queued.frames
}

/// Returned through `x8`.
#[repr(C)]
struct Statistics([i64; 3]);

extern "C" fn statistics() -> Statistics {
    Statistics([0; 3])
}

// ---------- The input stream ----------
// Never open. The SDK passes the calls to the stream's Impl pointer, which is null for a type that never opened (sdk+0x1f7040 reads
// [Impl+0x340] first: SIGSEGV at address 0x340), and only GetInputStreamState answers a null Impl itself (0, closed; sdk+0x1f6020). The
// Legend of Zelda: Ocarina of Time asks the state of its two microphone streams, purges them when they are not started (main+0x336ee7c, the
// crash when a song is played), and reads their statistics each update (main+0x336d5d4); it opens them only when a virtual input device is
// listed, so here never. The state is closed, a purge does nothing, the statistics are zero (InputStreamImpl::GetStatistics zeroes its
// result first, sdk+0x1f6ff4), the free and capacity counts 0, the gain 1.

/// nn::audio::StreamFormat, 12 bytes: returned in registers.
#[repr(C)]
struct Format {
    format: i32,
    channels: i32,
    rate: i32,
}

extern "C" fn input_format() -> Format {
    Format {
        format: FORMAT_PCM16,
        channels: 1,
        rate: RATE,
    }
}

extern "C" fn unity_gain() -> f32 {
    1.0
}

from_call_site! {
    open_event_at "pn_os_open_at" open_flags "x7";
    open_without_event_at "pn_os_open_ne_at" open_without_event "x7";
}

from_call_site_on_big_stack! {
    stop_big "pn_os_stop_bs" stop "x1";
    close_big "pn_os_close_bs" close_stream "x1";
    start_big "pn_os_start_bs" start_stream "x1";
    start_streams_big "pn_os_startn_bs" start_streams "x2";
}

takeovers! { pn_hle_audio_stream_force:
    c"_ZN2nn5audio29GetDefaultVirtualOutputDeviceEPNS0_15AudioDeviceNameE" => default_device, c"connect to auddmg:u; the host has one output: its name";
    c"_ZN2nn5audio32GetVirtualOutputDevicePropertiesEPNS0_23VirtualDevicePropertiesERKNS0_15AudioDeviceNameE" => properties, c"connect to auddmg:u; the host's virtual output properties";
    c"_ZN2nn5audio16OpenOutputStreamEPNS0_16OutputStreamTypeEPNS_2os11SystemEventEPvmRKNS0_15AudioDeviceNameERKNS0_12StreamFormatEiiNS_4util10BitFlagSetILi32ENS0_16OutputStreamFlagEEE" => open_event_at, c"connect to auddmg:u; an AudioOut of the host's";
    c"_ZN2nn5audio16OpenOutputStreamEPNS0_16OutputStreamTypeEPNS_2os11SystemEventEPvmRKNS0_15AudioDeviceNameERKNS0_12StreamFormatEii" => open_event_at, c"connect to auddmg:u (event, no flags); an AudioOut of the host's";
    c"_ZN2nn5audio16OpenOutputStreamEPNS0_16OutputStreamTypeEPvmRKNS0_15AudioDeviceNameERKNS0_12StreamFormatEiNS_4util10BitFlagSetILi32ENS0_16OutputStreamFlagEEE" => open_without_event_at, c"connect to auddmg:u (no event: the game polls); an AudioOut of the host's";
    c"_ZN2nn5audio16StopOutputStreamEPNS0_16OutputStreamTypeE" => stop_big, c"stop the stream's output";
    c"_ZN2nn5audio17PurgeOutputStreamEPNS0_16OutputStreamTypeE" => purge, c"drop the frames not yet played";
    c"_ZN2nn5audio17CloseOutputStreamEPNS0_16OutputStreamTypeE" => close_big, c"close the stream's output";
    c"_ZN2nn5audio20GetOutputStreamStateEPKNS0_16OutputStreamTypeE" => state, c"stream state: 0 not open, 1 stopped, 2 started";
    c"_ZN2nn5audio29GetOutputStreamFreeFrameCountEPKNS0_16OutputStreamTypeE" => free_frames, c"frames the stream can take: the capacity less the frames queued";
    c"_ZN2nn5audio17StartOutputStreamEPNS0_16OutputStreamTypeE" => start_big, c"start the stream's output";
    c"_ZN2nn5audio18StartOutputStreamsEPKPNS0_16OutputStreamTypeEi" => start_streams_big, c"start several streams' outputs";
    c"_ZN2nn5audio17WriteOutputStreamEPNS0_16OutputStreamTypeEPKvi" => write, c"frames to play: one 16-bit interleaved block on the stream's AudioOut";
    c"_ZN2nn5audio19SetOutputStreamGainEPNS0_16OutputStreamTypeEfNS_8TimeSpanE" => set_gain, c"stream gain: the AudioOut's volume (no fade)";
    c"_ZN2nn5audio31GetOutputStreamFilledFrameCountEPKNS0_16OutputStreamTypeE" => filled_frames, c"frames written and not yet played";
    c"_ZN2nn5audio25GetOutputStreamStatisticsEPNS0_16OutputStreamTypeEb" => statistics, c"stream statistics: none kept";
    c"_ZN2nn5audio23ListVirtualInputDevicesEPNS0_15AudioDeviceNameEi" => none, c"connect to auddmg:u; the host has no microphone: no device";
    c"_ZN2nn5audio31GetVirtualInputDevicePropertiesEPNS0_23VirtualDevicePropertiesERKNS0_15AudioDeviceNameE" => fails, c"connect to auddmg:u; no such device";
    c"_ZN2nn5audio15OpenInputStreamEPNS0_15InputStreamTypeEPvmRKNS0_15AudioDeviceNameERKNS0_12StreamFormatEi" => fails, c"connect to auddmg:u; no microphone on the host: fails";
    c"_ZN2nn5audio16CloseInputStreamEPNS0_15InputStreamTypeE" => nothing, c"input stream, never open";
    c"_ZN2nn5audio16StartInputStreamEPNS0_15InputStreamTypeE" => fails, c"input stream, never open";
    c"_ZN2nn5audio15StopInputStreamEPNS0_15InputStreamTypeE" => nothing, c"input stream, never open";
    c"_ZN2nn5audio15ReadInputStreamEPNS0_15InputStreamTypeEPvi" => none, c"input stream, never open: nothing read";
    c"_ZN2nn5audio30GetInputStreamFilledFrameCountEPKNS0_15InputStreamTypeE" => none, c"input stream, never open: nothing captured";
    c"_ZN2nn5audio20GetInputStreamFormatEPKNS0_15InputStreamTypeE" => input_format, c"input stream, never open: 48 kHz mono PCM16";
    c"_ZN2nn5audio19GetInputStreamStateEPKNS0_15InputStreamTypeE" => none, c"input stream, never open: closed (0)";
    c"_ZN2nn5audio16PurgeInputStreamEPNS0_15InputStreamTypeE" => nothing, c"input stream, never open: nothing buffered";
    c"_ZN2nn5audio24GetInputStreamStatisticsEPNS0_15InputStreamTypeEb" => statistics, c"input stream, never open: zero";
    c"_ZN2nn5audio28GetInputStreamFreeFrameCountEPKNS0_15InputStreamTypeE" => none, c"input stream, never open: none";
    c"_ZN2nn5audio32GetInputStreamCapacityFrameCountEPKNS0_15InputStreamTypeE" => none, c"input stream, never open: none";
    c"_ZN2nn5audio18GetInputStreamGainEPKNS0_15InputStreamTypeE" => unity_gain, c"input stream, never open: 1";
    c"_ZN2nn5audio18SetInputStreamGainEPNS0_15InputStreamTypeEfNS_8TimeSpanE" => nothing, c"input stream, never open: nothing to ramp";
}
