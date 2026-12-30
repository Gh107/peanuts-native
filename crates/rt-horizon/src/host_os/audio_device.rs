// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! nn::audio device controls. The system controls playback volume. The guest
//! can read back its own volume and auto-tune settings independently of it.
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

static VOLUME: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static AUTO_TUNE: AtomicBool = AtomicBool::new(false);

extern "C" fn channels() -> i32 {
    2
}

extern "C" fn set_volume(_: *const c_char, volume: f32) {
    VOLUME.store(volume.to_bits(), SeqCst);
}

extern "C" fn volume(_: *const c_char) -> f32 {
    f32::from_bits(VOLUME.load(SeqCst))
}

extern "C" fn set_auto_tune(on: u32) {
    AUTO_TUNE.store(on & 1 != 0, SeqCst);
}

extern "C" fn auto_tune() -> u32 {
    AUTO_TUNE.load(SeqCst).into()
}

#[cfg(target_os = "android")]
unsafe extern "C" {
    fn hle_bind_system_event(event: *mut c_void, autoclear: i32);
}

// SDK 7 binds every switch event. The fixed device never signals a change.
unsafe extern "C" fn switch_event(event: *mut c_void) {
    // SAFETY: the SDK supplies writable SystemEvent storage on the guest thread.
    unsafe { hle_bind_system_event(event, 0) }
}

// Later SDKs allow one acquisition per process for each direction. Metroid
// Dread checks for 0x499 on a second output request. Portal 2 requests input
// separately even on a host without a microphone.
unsafe fn acquire(taken: &AtomicBool, event: *mut c_void) -> u32 {
    if taken.swap(true, SeqCst) {
        return 0x499;
    }
    // SAFETY: only the first caller binds the supplied SystemEvent.
    unsafe { switch_event(event) };
    0
}

unsafe extern "C" fn notify_output(event: *mut c_void) -> u32 {
    static OUTPUT: AtomicBool = AtomicBool::new(false);
    // SAFETY: caller supplies a SystemEvent under the SDK contract.
    unsafe { acquire(&OUTPUT, event) }
}

unsafe extern "C" fn notify_input(event: *mut c_void) -> u32 {
    static INPUT: AtomicBool = AtomicBool::new(false);
    // SAFETY: caller supplies a SystemEvent under the SDK contract.
    unsafe { acquire(&INPUT, event) }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_audio_device_force: [super::ForceEntry; 10] = [
    super::ForceEntry {
        name: c"_ZN2nn5audio41GetActiveAudioDeviceChannelCountForOutputEv".as_ptr(),
        function: channels as *const c_void,
        why: c"output channel count: 2".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio26SetAudioDeviceOutputVolumeEPKNS0_15AudioDeviceNameEf".as_ptr(),
        function: set_volume as *const c_void,
        why: c"device volume; kept for the getter, not applied by the host".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio26GetAudioDeviceOutputVolumeEPKNS0_15AudioDeviceNameE".as_ptr(),
        function: volume as *const c_void,
        why: c"device volume: what the game last set (1.0 at start)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio40SetDeviceOutputVolumeAutoTuneModeEnabledEb".as_ptr(),
        function: set_auto_tune as *const c_void,
        why: c"device volume auto-tune; kept for the getter, not applied by the host".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio39IsDeviceOutputVolumeAutoTuneModeEnabledEv".as_ptr(),
        function: auto_tune as *const c_void,
        why: c"device volume auto-tune: what the game last set (off at start)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio39AcquireAudioDeviceNotificationForOutputEPNS_2os11SystemEventE"
            .as_ptr(),
        function: notify_output as *const c_void,
        why: c"output device change notification: bound, never signaled".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio36AcquireAudioOutputDeviceNotificationEPNS_2os11SystemEventE".as_ptr(),
        function: notify_output as *const c_void,
        why: c"output device change notification (SDK 21 name): bound, never signaled".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio38AcquireAudioDeviceNotificationForInputEPNS_2os11SystemEventE"
            .as_ptr(),
        function: notify_input as *const c_void,
        why:
            c"input device change notification: bound, never signaled (the host has no microphone)"
                .as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio36AcquireAudioDeviceSwitchNotificationEPNS_2os11SystemEventE".as_ptr(),
        function: switch_event as *const c_void,
        why: c"output device switch notification (SDK 7 name): bound, never signaled".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn5audio21GetActiveChannelCountEv".as_ptr(),
        function: channels as *const c_void,
        why: c"output channel count (SDK 7 name): 2".as_ptr(),
    },
];

#[cfg(not(target_os = "android"))]
unsafe fn hle_bind_system_event(event: *mut c_void, autoclear: i32) {
    assert_eq!(autoclear, 0);
    // SAFETY: desktop tests supply a byte counting bindings for each event.
    unsafe { *event.cast::<u8>() += 1 };
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn notification_ownership() {
    let mut first = 0u8;
    let mut second = 0u8;
    let output = (&raw mut first).cast();
    let input = (&raw mut second).cast();
    // SAFETY: both counters live through the calls to the test binder.
    unsafe {
        assert_eq!(notify_output(output), 0);
        assert_eq!(notify_output(input), 0x499);
        assert_eq!(notify_input(input), 0);
        assert_eq!(notify_input(output), 0x499);
        assert_eq!((first, second), (1, 1));
        switch_event(output);
        switch_event(output);
    }
    assert_eq!((first, second), (3, 1));
}

#[test]
fn device_settings() {
    let default = std::ptr::null();
    assert_eq!(channels(), 2);
    assert_eq!(volume(default), 1.0);
    assert_eq!(auto_tune(), 0);
    for bits in [0.25f32.to_bits(), (-0.0f32).to_bits(), 0x7fc0_4321] {
        set_volume(default, f32::from_bits(bits));
        assert_eq!(
            volume(c"AudioBuiltInSpeakerOutput".as_ptr()).to_bits(),
            bits
        );
    }
    set_auto_tune(3);
    assert_eq!(auto_tune(), 1);
    set_auto_tune(2);
    assert_eq!(auto_tune(), 0);
}
