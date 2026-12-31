// SPDX-License-Identifier: GPL-3.0-only
//! A game's native dynamic resolution, kept to a verified floor (the profile's `drs_floor` row, `DM_DRS_FLOOR_ROWS`): its controller's scale range is two
//! floats in main, the least, then the most. `DM_DYNAMIC_RESOLUTION=1` (the launcher's Dynamic resolution, offered for a pack whose rewrite
//! carries the DYNAMIC_RESOLUTION capability) with every check holding (the words of the rewritten controller) keeps the least at the row's floor and
//! the native current scale and UV controller intact; otherwise both stay at 1.0, full resolution. Written whenever they differ, whatever the
//! frame rate cap. NieR:Automata 1.0.3 has the rows (its README.md, "Frame interval and dynamic resolution").

use super::super::module::modules;
use super::{Own, Text, log, read, read_into, write_32};
use crate::fps_rows::{PnDrsFloor, pn_hz_drs_floor};
use rt_config::env_store;
use std::ptr::null;

struct Floor {
    /// Where the two are.
    at: u64,
    /// The least scale, `None` for full resolution.
    least: Option<u32>,
}
static FLOOR: Own<Option<Option<Floor>>> = Own::new(None);

fn find() -> Option<Floor> {
    let mut row = std::mem::MaybeUninit::<PnDrsFloor>::uninit();
    let spec = env_store::drs_floor_rows().map_or(null(), |s| s.as_ptr());
    let mut base = None;
    for m in modules().iter().filter(|m| m.name() == c"main") {
        // SAFETY: C strings, and room for the row, which it always writes.
        let n = unsafe { pn_hz_drs_floor(spec, m.build_id().as_ptr(), row.as_mut_ptr()) };
        if n < 0 {
            log(format_args!(
                "[RED] main: DM_DRS_FLOOR_ROWS: a malformed dynamic-resolution floor row (drs_floor); none applied"
            ));
        }
        if n > 0 {
            base = Some(m.base as u64);
        }
    }
    let base = base?;
    // SAFETY: written above.
    let row = unsafe { row.assume_init_ref() };
    let asked = env_store::dynamic_resolution().map(|asked| (asked, asked.to_bytes()));
    if let Some((text, value)) = asked
        && value != b"0"
        && value != b"1"
    {
        log(format_args!(
            "[RED] DM_DYNAMIC_RESOLUTION={}: must be 0 or 1; keeping full resolution",
            Text(text.as_ptr())
        ));
    }
    let mut dynamic = matches!(asked, Some((_, b"1")));
    if dynamic {
        dynamic = row.check[..row.nchecks as usize].iter().all(|check| {
            let mut have = 0u64;
            let at = base + u64::from(check.off);
            // SAFETY: a width of at most 8.
            let read = unsafe { read_into(at, (&raw mut have).cast(), check.width.into()) };
            read != 0 && have == check.want
        });
        if !dynamic {
            log(format_args!(
                "[RED] dynamic resolution needs a verified native scale/UV rewrite; keeping full resolution"
            ));
        }
    }
    let what = Text(row.what.as_ptr());
    if dynamic {
        log(format_args!(
            "main: {what} on; native controller, {}-100% scale (DM_DYNAMIC_RESOLUTION)",
            (f32::from_bits(row.floor_bits) * 100.0 + 0.5) as i32
        ));
    } else {
        log(format_args!(
            "main: {what} off; full resolution (DM_DYNAMIC_RESOLUTION)"
        ));
    }
    Some(Floor {
        at: base + u64::from(row.place),
        least: dynamic.then_some(row.floor_bits),
    })
}

pub fn tick() {
    const FULL: u32 = 1.0f32.to_bits();
    // SAFETY: the presenting thread's, and held only here.
    let Some(floor) = unsafe { FLOOR.get() }.get_or_insert_with(find) else {
        return;
    };
    let Some(range) = read::<8>(floor.at).map(u64::from_ne_bytes) else {
        return;
    };
    let least = floor.least.unwrap_or(FULL);
    // SAFETY: the controller's range, just read.
    unsafe {
        if range as u32 != least {
            write_32(floor.at, least);
        }
        if floor.least.is_none() && (range >> 32) as u32 != FULL {
            write_32(floor.at + 4, FULL);
        }
    }
}
