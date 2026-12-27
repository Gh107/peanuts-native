// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_uecvar.c.
//! Unreal's texture streaming pool, `r.Streaming.PoolSize` in MB: raised when the game sets less than `DM_UE_TEXTURE_POOL` or its
//! profile's `ue_texture_pool`. 0 leaves the game's value; a larger one or -1 (no pool size) stays.
//!
//! The rewriter finds Unreal's console variables in main by their names (`packer/ue_cvar.py`, the fixups' `UE_CVAR:<name>`). The
//! loader reads them into main's module, and `main.c` hands them over here once, before the game runs.

use std::ffi::{c_char, c_int, c_void};
use std::fmt::Arguments;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};

use rt_config::env_store::ue_texture_pool;
use rt_config::log::{Hex, log};

const POOL_SIZE: &[u8] = b"r.Streaming.PoolSize";
/// Where a variable's object points to its values, the game thread's and the render thread's.
const VALUES: u64 = 0x10;
/// The most raises logged: a game may set its value again and again.
const RAISES_LOGGED: u32 = 8;

/// An Unreal console variable the rewriter found in main: its registered name and its `TAutoConsoleVariable`'s offset in main.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnUeCvar {
    pub name: [c_char; 32],
    pub off: u64,
}

/// `plat_mem_read`: 0 when all of it was read, without a fault when it cannot be.
type PnGuestRead = unsafe extern "C" fn(u64, *mut c_void, usize) -> c_int;
/// `dm_guest_write_prepare`.
type PnGuestPrepare = unsafe extern "C" fn(*mut c_void, usize);

/// What the host knows of the pool before the game runs.
struct Main {
    base: u64,
    /// The variable's offset in main, 0 for none.
    pool: u64,
    /// The profile's size, and what the phone's memory allows of it.
    profile: i32,
    capped: i32,
    read: PnGuestRead,
    prepare: PnGuestPrepare,
}

/// The size to raise the pool to, and who asks for it.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    mb: i32,
    from: &'static str,
}

static MAIN: OnceLock<Main> = OnceLock::new();
/// Decided at the first frame; `None`: the game's value stays.
static TARGET: OnceLock<Option<Target>> = OnceLock::new();
static RAISES: AtomicU32 = AtomicU32::new(0);

/// The offset of the variable registered under `name`, 0 when the rewriter found none: not an Unreal main, not one of `ue_cvar.py`'s
/// `NAMES`, or registered at two objects.
fn offset(vars: &[PnUeCvar], name: &[u8]) -> u64 {
    let named = |v: &&PnUeCvar| {
        let held = v.name.iter().map(|&c| c as u8).take_while(|&c| c != 0);
        held.eq(name.iter().copied())
    };
    vars.iter().find(named).map_or(0, |v| v.off)
}

impl Main {
    /// `switch` is `DM_UE_TEXTURE_POOL`, which the phone's memory does not cap.
    fn target(&self, switch: Option<i32>, log: &mut dyn FnMut(Arguments)) -> Option<Target> {
        let (mb, from) = match switch {
            Some(mb) => (mb, "DM_UE_TEXTURE_POOL"),
            None if self.capped < self.profile => {
                (self.capped, "game profile ue_texture_pool (RAM-capped)")
            }
            None => (self.capped, "game profile ue_texture_pool"),
        };
        if mb <= 0 {
            if self.profile != 0 {
                log(format_args!(
                    "main: Unreal r.Streaming.PoolSize left as the game sets it ({from})"
                ));
            }
            return None;
        }
        if self.pool == 0 {
            log(format_args!(
                "[RED] main: Unreal r.Streaming.PoolSize not found in main by the rewriter (ue_cvar.py; {from} {mb} MB not applied)"
            ));
            return None;
        }
        log(format_args!(
            "main: Unreal r.Streaming.PoolSize at main+{}, raised to {mb} MB ({from})",
            Hex(self.pool)
        ));
        Some(Target { mb, from })
    }

    /// The guest's bytes at `at`; none for what cannot be read.
    fn get<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        // SAFETY: `read` fills the N bytes of `bytes`, and answers an address it cannot read (the contract of pn_hz_ue_cvar_main).
        let read = at >= 0x1000 && unsafe { (self.read)(at, bytes.as_mut_ptr().cast(), N) } == 0;
        read.then_some(bytes)
    }

    /// The game sets its value after boot and may set it again, so every frame looks.
    fn raise(&self, target: &Target, raises: &AtomicU32, log: &mut dyn FnMut(Arguments)) {
        if self.base == 0 {
            return;
        }
        let object = self.base.wrapping_add(self.pool);
        let Some(values) = self
            .get(object.wrapping_add(VALUES))
            .map(u64::from_ne_bytes)
        else {
            return;
        };
        if values == 0 {
            return; // not created yet
        }
        for (thread, at) in [("game", values), ("render", values.wrapping_add(4))] {
            let Some(now) = self.get(at).map(i32::from_ne_bytes) else {
                continue;
            };
            if now <= 0 || now >= target.mb {
                continue;
            }
            let value = at as *mut i32;
            // SAFETY: the variable's value in the game's data, which was just read; the game's threads read it at any time, so the
            // store is atomic wherever Rust has one (an Unreal value is aligned).
            unsafe {
                (self.prepare)(value.cast(), size_of::<i32>());
                if value.is_aligned() {
                    AtomicI32::from_ptr(value).store(target.mb, Relaxed);
                } else {
                    value.write_unaligned(target.mb);
                }
            }
            if raises.load(Relaxed) < RAISES_LOGGED {
                raises.fetch_add(1, Relaxed);
                log(format_args!(
                    "main: Unreal r.Streaming.PoolSize ({thread} thread) {now} → {} MB ({})",
                    target.mb, target.from
                ));
            }
        }
    }
}

/// Main, before the game runs: where it is loaded, the `n` console variables the rewriter found in it, and its profile's
/// `ue_texture_pool`, as it is and as `pn_mem_ue_pool_target_mb` caps it. `read` is `plat_mem_read`, `prepare`
/// `dm_guest_write_prepare`. Only the first call counts.
///
/// # Safety
/// `vars` has `n` variables (NULL only with 0). Main stays loaded at `base`; `read` and `prepare` hold to what those two do.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_ue_cvar_main(
    base: *const u8,
    vars: *const PnUeCvar,
    n: usize,
    profile_mb: i32,
    capped_mb: i32,
    read: PnGuestRead,
    prepare: PnGuestPrepare,
) {
    let vars = if n == 0 {
        &[]
    } else {
        // SAFETY: `n` variables by the contract, read only during this call.
        unsafe { std::slice::from_raw_parts(vars, n) }
    };
    let _ = MAIN.set(Main {
        base: base as u64,
        pool: offset(vars, POOL_SIZE),
        profile: profile_mb,
        capped: capped_mb,
        read,
        prepare,
    });
}

/// Every present (`nvn_present.c`, whose own empty one is weak): raises the pool the game set too small. Nothing in a program that
/// loaded no main.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_cvar_tick() {
    let Some(main) = MAIN.get() else {
        return;
    };
    let target = TARGET.get_or_init(|| main.target(ue_texture_pool(), &mut log));
    if let Some(target) = target {
        main.raise(target, &RAISES, &mut log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(name: &[u8], off: u64) -> PnUeCvar {
        let mut v = PnUeCvar { name: [0; 32], off };
        for (to, &b) in v.name.iter_mut().zip(name) {
            *to = b as c_char;
        }
        v
    }

    unsafe extern "C" fn read(at: u64, out: *mut c_void, n: usize) -> c_int {
        // SAFETY: the tests ask only for what they own.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.cast(), n) };
        0
    }
    unsafe extern "C" fn no_read(_: u64, _: *mut c_void, _: usize) -> c_int {
        -1
    }
    unsafe extern "C" fn prepare(_: *mut c_void, n: usize) {
        assert_eq!(n, 4);
    }

    fn main(pool: u64, profile: i32, capped: i32) -> Main {
        Main {
            base: 0,
            pool,
            profile,
            capped,
            read,
            prepare,
        }
    }

    fn ask(m: &Main, switch: Option<i32>) -> (Option<i32>, String) {
        let mut line = String::new();
        let target = m.target(switch, &mut |l| line += &l.to_string());
        (target.map(|t| t.mb), line)
    }

    #[test]
    fn a_variable_is_found_by_its_whole_name() {
        let vars = [
            var(b"t.MaxFPS", 0x20100),
            var(b"r.Streaming.PoolSize", 0x205c8),
            var(b"r.Streaming.PoolSize", 0x30000),
            var(&[b'x'; 32], 7),
        ];
        assert_eq!(offset(&vars, POOL_SIZE), 0x205c8);
        assert_eq!(offset(&vars, b"t.MaxFPS"), 0x20100);
        assert_eq!(offset(&vars, &[b'x'; 32]), 7);
        for none in [&b"r.Streaming.LimitPoolSizeToVRAM"[..], b"r.Streaming", b""] {
            assert_eq!(offset(&vars, none), 0);
        }
        assert_eq!(offset(&[], POOL_SIZE), 0);
    }

    #[test]
    fn the_switch_goes_before_the_profile_and_is_not_capped() {
        let m = main(0x40, 1000, 300);
        let (mb, line) = ask(&m, Some(1200));
        assert_eq!(mb, Some(1200));
        assert_eq!(
            line,
            "main: Unreal r.Streaming.PoolSize at main+0x40, raised to 1200 MB (DM_UE_TEXTURE_POOL)"
        );
        let (mb, line) = ask(&m, None);
        assert_eq!(mb, Some(300));
        assert!(line.ends_with("raised to 300 MB (game profile ue_texture_pool (RAM-capped))"));
        let (mb, line) = ask(&main(0x40, 250, 250), None);
        assert_eq!(mb, Some(250));
        assert!(line.ends_with("raised to 250 MB (game profile ue_texture_pool)"));
    }

    #[test]
    fn a_pool_left_alone_is_named_only_for_a_game_with_a_size() {
        let left =
            "main: Unreal r.Streaming.PoolSize left as the game sets it (DM_UE_TEXTURE_POOL)";
        for switch in [0, -1] {
            assert_eq!(
                ask(&main(0x40, 1000, 1000), Some(switch)),
                (None, left.into())
            );
            assert_eq!(ask(&main(0x40, 0, 0), Some(switch)), (None, String::new()));
        }
        assert_eq!(ask(&main(0, 0, 0), None), (None, String::new()));
    }

    #[test]
    fn a_missing_variable_is_named_in_red() {
        let (mb, line) = ask(&main(0, 0, 0), Some(900));
        assert_eq!(mb, None);
        assert_eq!(
            line,
            "[RED] main: Unreal r.Streaming.PoolSize not found in main by the rewriter (ue_cvar.py; DM_UE_TEXTURE_POOL 900 MB not applied)"
        );
    }

    #[test]
    fn only_a_smaller_pool_is_raised_and_eight_raises_are_logged() {
        let mut values = [200i32, 200];
        let mut object = [0u64; 3];
        let mut m = main(0, 0, 0);
        m.base = object.as_mut_ptr().expose_provenance() as u64;
        let at = values.as_mut_ptr();
        // SAFETY: both arrays live to the end of the test.
        let set = |v: [i32; 2]| unsafe { at.cast::<[i32; 2]>().write_volatile(v) };
        // SAFETY: as above.
        let now = || unsafe { at.cast::<[i32; 2]>().read_volatile() };
        let object_at = object.as_mut_ptr();
        // SAFETY: as above.
        let points_to = |v: u64| unsafe { object_at.add(2).write_volatile(v) };
        let target = Target {
            mb: 1000,
            from: "t",
        };
        let raises = AtomicU32::new(0);
        let mut lines = Vec::new();
        let mut tick = |m: &Main| m.raise(&target, &raises, &mut |l| lines.push(l.to_string()));

        tick(&m); // the variable is not created yet
        assert_eq!(now(), [200, 200]);
        points_to(at.expose_provenance() as u64);
        for (game, after) in [
            ([200, 1], [1000, 1000]),
            ([1000, 999], [1000, 1000]),
            ([2000, -1], [2000, -1]),
            ([0, 200], [0, 1000]),
        ] {
            set(game);
            tick(&m);
            assert_eq!(now(), after);
        }
        for _ in 0..5 {
            set([200, 200]);
            tick(&m);
            assert_eq!(now(), [1000, 1000]);
        }
        set([200, 200]);
        m.read = no_read;
        tick(&m);
        assert_eq!(now(), [200, 200]);
        assert_eq!(lines.len(), 8);
        assert_eq!(
            lines[..2],
            [
                "main: Unreal r.Streaming.PoolSize (game thread) 200 → 1000 MB (t)",
                "main: Unreal r.Streaming.PoolSize (render thread) 1 → 1000 MB (t)"
            ]
        );
    }
}
