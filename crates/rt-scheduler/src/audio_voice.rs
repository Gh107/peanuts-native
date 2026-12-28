// SPDX-License-Identifier: GPL-3.0-only
//! A game may briefly pause several voices together to realign sound with its frame timeline.
//! Count the restarts once per group. A long pause (e.g. a menu) does not count.

struct Voices {
    paused: [(usize, u64); 64],
    last_group: u64,
}

impl Voices {
    const fn new() -> Self {
        Self {
            paused: [(0, 0); 64],
            last_group: 0,
        }
    }

    fn note(&mut self, voice: usize, state: i32, now: u64) -> bool {
        let slot = self.paused.iter().position(|entry| entry.0 == voice);
        if state == 2 {
            // Paused: reuse a free slot (time zero) or the oldest.
            let index = slot.unwrap_or_else(|| {
                self.paused
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, entry)| entry.1)
                    .unwrap()
                    .0
            });
            self.paused[index] = (voice, now);
        } else if let Some(entry) = slot {
            let (_, paused) = std::mem::take(&mut self.paused[entry]);
            if state == 0
                && now.wrapping_sub(paused) < 300_000_000
                && now.wrapping_sub(self.last_group) > 50_000_000
            {
                self.last_group = now;
                return true;
            }
        }
        false
    }
}

#[cfg(target_os = "android")]
/// cbindgen:ignore
mod host {
    use super::Voices;
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::{Mutex, OnceLock};

    type SetState = unsafe extern "C" fn(*mut c_void, i32);
    const NAME: &CStr = c"_ZN2nn5audio17SetVoicePlayStateEPNS0_9VoiceTypeENS1_9PlayStateE";

    // hle.h's hle_force_ent, retained by the host link even without a direct caller.
    #[repr(C)]
    struct ForceEntry {
        name: *const c_char,
        function: SetState,
        why: *const c_char,
    }
    // SAFETY: both pointers refer to immutable literals.
    unsafe impl Sync for ForceEntry {}

    #[unsafe(no_mangle)]
    #[unsafe(link_section = "swforce")]
    static pn_voice_force: ForceEntry = ForceEntry {
        name: NAME.as_ptr(),
        function: set_state,
        why: c"voice play state: the SDK's own, then noted for the audio follower".as_ptr(),
    };

    unsafe extern "C" {
        fn guest_sym(name: *const c_char) -> *mut c_void;
        safe fn now_ns() -> u64;
    }

    unsafe extern "C" fn set_state(voice: *mut c_void, state: i32) {
        static ORIGINAL: OnceLock<SetState> = OnceLock::new();
        static VOICES: Mutex<Voices> = Mutex::new(Voices::new());
        if ORIGINAL.get().is_none() {
            // SAFETY: the SDK symbol has the SetState ABI. Retry missing symbols on the next call.
            let ptr = unsafe { guest_sym(NAME.as_ptr()) };
            if !ptr.is_null() {
                let _ = ORIGINAL.set(unsafe { std::mem::transmute::<*mut c_void, SetState>(ptr) });
            }
        }
        if let Some(original) = ORIGINAL.get() {
            // SAFETY: forward the guest's arguments unchanged before recording the transition.
            unsafe { original(voice, state) };
        }
        let now = now_ns();
        let group =
            VOICES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .note(voice as usize, state, now);
        if group {
            crate::audio_follow::pn_as_resync(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_boundaries_and_stop() {
        let mut voices = Voices::new();
        for id in 1..=5 {
            assert!(!voices.note(id, 2, 100_000_000));
        }
        assert!(voices.note(1, 0, 200_000_000));
        assert!(!voices.note(2, 0, 250_000_000));
        assert!(voices.note(3, 0, 250_000_001));
        assert!(!voices.note(4, 1, 300_000_000));
        assert!(!voices.note(4, 0, 350_000_000));
        assert!(!voices.note(5, 0, 400_000_000));
    }

    #[test]
    fn repeated_pause_refreshes_oldest_slot() {
        let mut voices = Voices::new();
        for id in 1..=64 {
            voices.note(id, 2, id as u64);
        }
        voices.note(1, 2, 65);
        voices.note(65, 2, 66);
        assert!(!voices.note(2, 0, 100_000_000));
        assert!(voices.note(1, 0, 100_000_000));
    }
}
