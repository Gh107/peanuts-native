// SPDX-License-Identifier: GPL-3.0-only
// The events are from igawa6's C implementation in engine/host/hle_codec_video.c.
//! The sync handles of released buffers (`nn::gs`) and the sync point events that wait for them (`nn::syncpt::sdk`): a player's worker waits on
//! one, in a MultiWait, for the handle of the picture it expects. Their library is set up by the graphics initialisation the host replaces, so
//! CreateSyncPointEvent jumped through its null table (pc 0).

use super::{
    Ptr, SESSION, guest, hle_bind_system_event, hle_clear_system_event, hle_signal_system_event,
};
use crate::host_os::native::HostMutex;
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// 'DmCS': a sync handle the host made.
const HANDLE: u32 = 0x5343_6d44;
/// `DM_SYNC_NEVER` of `hle.h`: GameChat's camera pictures, which never come (`host_os/misc.rs`).
const NEVER: u32 = 0x4e43_6d44;

/// `nn::gs::NativeSyncHandle`: a buffer of a decoder, at one of its releases.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Handle {
    pub magic: u32,
    pub decoder: u32,
    pub buffer: u32,
    pub generation: u32,
}

impl Handle {
    pub(super) fn new(decoder: u32, buffer: u32, generation: u32) -> Self {
        Self {
            magic: HANDLE,
            decoder,
            buffer,
            generation,
        }
    }

    /// Whether the buffer holds the picture of that release. A handle the host did not make (another nn::gs user) reads as signalled.
    fn reached(&self) -> bool {
        if self.magic == NEVER {
            return false;
        }
        if self.magic != HANDLE {
            static SAID: AtomicBool = AtomicBool::new(false);
            if (self.magic | self.decoder) != 0 && !SAID.swap(true, Relaxed) {
                log(format_args!(
                    "[RED] nn::codec: a sync handle the host did not make ({:#x}): signalled",
                    self.magic
                ));
            }
            return true;
        }
        if self.generation == 0 {
            return true;
        }
        // held until the decoder's lock is: Finalize cannot free it in between
        let session = SESSION.lock();
        let decoder = (self.decoder as usize).checked_sub(1);
        let decoder = decoder.and_then(|i| session.decoders.get(i));
        // SAFETY: a decoder leaves the table, under this lock, before it is freed.
        let Some(decoder) = decoder.and_then(|d| unsafe { d.0.as_ref() }) else {
            return true;
        };
        let mut state = decoder.state.lock();
        let Some(buffer) = state.buffers.get(self.buffer as usize) else {
            return true;
        };
        let reached = buffer.filled && buffer.filled_generation >= self.generation;
        if !reached && env_store::codec_stats() {
            state.timing.none += 1;
        }
        reached
    }
}

pub(super) unsafe extern "C" fn try_wait(handle: &Handle) -> bool {
    handle.reached()
}

/// `SyncPointEventType` (0x80 bytes in Bananza's layout): a SystemEvent the host binds, of 0x30 bytes, and what it waits for at 0x40.
#[repr(C)]
pub(super) struct Event {
    system: [u8; 0x40],
    magic: u32,
    armed: u32,
    wanted: Handle,
}

/// The armed events, after a decoder's lock in the order of the locks.
static ARMED: HostMutex<[Ptr<Event>; 64]> = HostMutex::new([Ptr(null_mut()); 64]);

/// A buffer of a decoder was filled: signals the events waiting for it. The decoder's lock is held.
pub(super) fn fire(decoder: u32, buffer: u32, filled_generation: u32) {
    let mut armed = ARMED.lock();
    for slot in armed.iter_mut().filter(|slot| !slot.0.is_null()) {
        let event = slot.0;
        // SAFETY: an armed event is the game's until it is disarmed, which takes this lock.
        unsafe {
            let wanted = (*event).wanted;
            if (wanted.decoder, wanted.buffer) == (decoder, buffer)
                && filled_generation >= wanted.generation
            {
                (*event).armed = 0;
                *slot = Ptr(null_mut());
                hle_signal_system_event(event.cast());
            }
        }
    }
}

/// # Safety
/// `event` is the game's.
unsafe fn disarm(event: *mut Event) {
    for slot in ARMED.lock().iter_mut().filter(|slot| slot.0 == event) {
        *slot = Ptr(null_mut());
    }
    // SAFETY: the caller's contract.
    unsafe { (*event).armed = 0 };
}

pub(super) unsafe extern "C" fn create(event: *mut Event) -> u32 {
    // SAFETY: the game's event, here and below.
    unsafe {
        event.write_bytes(0, 1);
        hle_bind_system_event(event.cast(), 0);
        (*event).magic = HANDLE;
    }
    0
}

/// Links the event's SystemEvent.
pub(super) unsafe extern "C" fn initialize_holder(holder: *mut c_void, event: *mut c_void) {
    type Initialize = unsafe extern "C" fn(*mut c_void, *mut c_void);
    let initialize = guest!(
        c"_ZN2nn2os25InitializeMultiWaitHolderEPNS0_19MultiWaitHolderTypeEPNS0_15SystemEventTypeE",
        "nn::os::InitializeMultiWaitHolder(SystemEventType)"
    );
    // SAFETY: the SDK's function of that name.
    unsafe { transmute::<*mut c_void, Initialize>(initialize)(holder, event) }
}

/// Signalled when the decoder fills the awaited buffer.
pub(super) unsafe extern "C" fn request(event: *mut Event, handle: &Handle) -> u32 {
    // SAFETY: the game's event.
    unsafe {
        disarm(event);
        hle_clear_system_event(event.cast());
        (*event).wanted = *handle;
        (*event).armed = 1;
        let mut armed = ARMED.lock();
        let free = armed.iter_mut().find(|slot| slot.0.is_null());
        let armed_it = free.map(|slot| *slot = Ptr(event)).is_some();
        drop(armed);
        if !armed_it {
            log(format_args!(
                "[RED] nn::syncpt: more than 64 armed events: signalled at once"
            ));
            hle_signal_system_event(event.cast());
        } else if handle.reached() {
            disarm(event);
            hle_signal_system_event(event.cast());
        }
    }
    0
}

pub(super) unsafe extern "C" fn cancel(event: *mut Event) {
    // SAFETY: the game's event.
    unsafe {
        disarm(event);
        hle_clear_system_event(event.cast());
    }
}

/// Whether the awaited picture is in its buffer: the event's SystemEvent is signalled (manual clear, so the look leaves it signalled). Mario
/// Kart World's base game asks it before each request (main+0x19e779c, SDK 19.3.3); the SDK's own went through the same null table as
/// CreateSyncPointEvent (pc 0).
pub(super) unsafe extern "C" fn try_wait_event(event: *mut c_void) -> bool {
    type Look = unsafe extern "C" fn(*mut c_void) -> u32;
    let look = guest!(
        c"_ZN2nn2os18TryWaitSystemEventEPNS0_15SystemEventTypeE",
        "nn::os::TryWaitSystemEvent"
    );
    // SAFETY: the SDK's function of that name, which answers in the low byte.
    unsafe { transmute::<*mut c_void, Look>(look)(event) & 0xff != 0 }
}

pub(super) unsafe extern "C" fn destroy(event: *mut Event) {
    // SAFETY: the game's event.
    unsafe {
        disarm(event);
        super::destroy_system_event(event.cast());
        (*event).magic = 0;
    }
}
