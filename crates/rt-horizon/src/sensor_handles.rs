// SPDX-License-Identifier: GPL-3.0-only
//! Translate npad style flags to the SDK six-axis handle and back.
const DEVICES: usize = 3;
/// The style index of a full key controller; the others follow it in the order of [`STYLES`].
const FULL_KEY: u32 = 3;
const JOY_RIGHT: usize = 4;
/// The NpadStyleTag bits of each index: a GameCube controller counts as a full key one, and a Joy-Con 2 style as its
/// Joy-Con style.
const STYLES: [u32; 5] = [
    1 << 0 | 1 << 5,
    1 << 1,
    1 << 2 | 1 << 12,
    1 << 3 | 1 << 13,
    1 << 4 | 1 << 14,
];
/// The styles made of two Joy-Cons, which have two sensors.
const TWO_SENSORS: u32 = STYLES[1] | STYLES[2];
/// The index of a style set, as the SDK picks it: the first it has.
fn style_index(styles: u32) -> Option<usize> {
    STYLES.iter().position(|bits| styles & bits != 0)
}

fn handles(npad: u32, styles: u32, shown: u32) -> Vec<u32> {
    let Some(index) = style_index(styles & shown).or_else(|| style_index(styles)) else {
        return Vec::new();
    };
    let handle = |device: u32| (FULL_KEY + index as u32) | (npad & 0xff) << 8 | device << 16;
    match index {
        JOY_RIGHT => vec![handle(1)],
        3 => vec![handle(0)],
        _ if styles & TWO_SENSORS != 0 => vec![handle(0), handle(1)],
        _ => vec![handle(0)],
    }
}

/// nn::hid::GetSixAxisSensorHandles: how many were written of the handles for a style set on an npad, which is shown to the
/// game in `shown`. Of several styles the one shown counts.
///
/// # Safety
///
/// `out` must be null or valid for writes of `n` handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_six_axis_handles(
    out: *mut u32,
    n: i32,
    npad: u32,
    styles: u32,
    shown: u32,
) -> i32 {
    if out.is_null() || n <= 0 {
        return 0;
    }
    let all = handles(npad, styles, shown);
    let k = all.len().min(n as usize);
    // SAFETY: the caller's contract above; k is at most n.
    unsafe { out.copy_from_nonoverlapping(all.as_ptr(), k) };
    k as i32
}

/// The NpadStyleTag bits a handle is for, 0 for none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_six_axis_styles(handle: u32) -> u32 {
    let index = (handle & 0xff).wrapping_sub(FULL_KEY) as usize;
    if (handle >> 16 & 0xff) as usize >= DEVICES {
        return 0;
    }
    STYLES.get(index).copied().unwrap_or(0)
}
#[cfg(test)]
mod tests {
    use super::*;

    const FULL: u32 = 1 << 0;
    const HANDHELD: u32 = 1 << 1;
    const PAIR: u32 = 1 << 2;
    const LEFT: u32 = 1 << 3;
    const RIGHT: u32 = 1 << 4;

    #[test]
    fn a_handle_is_the_one_the_sdk_makes() {
        assert_eq!(handles(0, FULL, FULL), [0x3]);
        assert_eq!(handles(0x20, HANDHELD, HANDHELD), [0x2004, 0x1_2004]);
        assert_eq!(handles(0, PAIR, PAIR), [0x5, 0x1_0005]);
        assert_eq!(handles(1, LEFT, LEFT), [0x106]);
        assert_eq!(handles(1, RIGHT, RIGHT), [0x1_0107]);
        assert_eq!(
            handles(0, 1 << 12, 0),
            handles(0, PAIR, 0),
            "a Joy-Con 2 pair is a pair"
        );
        assert!(handles(0, 0, FULL).is_empty());
    }

    #[test]
    fn of_several_styles_the_one_shown_counts() {
        assert_eq!(handles(0, FULL | PAIR, PAIR), [0x5, 0x1_0005]);
        assert_eq!(handles(0, FULL | PAIR, FULL), [0x3, 0x1_0003]);
        assert_eq!(handles(0, FULL | PAIR, 0), [0x3, 0x1_0003]);
        assert_eq!(
            handles(0, PAIR | RIGHT, RIGHT),
            [0x1_0007],
            "one Joy-Con has one sensor"
        );
    }

    #[test]
    fn no_more_handles_than_asked_for_are_written() {
        let mut out = [u32::MAX; 3];
        // SAFETY: room for what each call asks.
        unsafe {
            assert_eq!(
                pn_hz_six_axis_handles(out.as_mut_ptr(), 1, 0, PAIR, PAIR),
                1
            );
            assert_eq!(out, [5, u32::MAX, u32::MAX]);
            assert_eq!(
                pn_hz_six_axis_handles(out.as_mut_ptr(), 3, 0, PAIR, PAIR),
                2
            );
            assert_eq!(out, [5, 0x1_0005, u32::MAX]);
            assert_eq!(
                pn_hz_six_axis_handles(out.as_mut_ptr(), -1, 0, PAIR, PAIR),
                0
            );
            assert_eq!(
                pn_hz_six_axis_handles(std::ptr::null_mut(), 2, 0, PAIR, PAIR),
                0
            );
        }
    }

    #[test]
    fn a_handle_reads_back_as_its_style() {
        for style in [FULL, HANDHELD, PAIR, LEFT, RIGHT] {
            for handle in handles(3, style, style) {
                assert_ne!(pn_hz_six_axis_styles(handle) & style, 0);
                assert_eq!(pn_hz_six_axis_styles(handle) & 0x1f, style);
            }
        }
        assert_eq!(
            pn_hz_six_axis_styles(0x2_0003) & 0x1f,
            FULL,
            "SDK 22's handle of a full key controller"
        );
        for none in [0, 2, 8, 0xff, 0x3_0003] {
            assert_eq!(pn_hz_six_axis_styles(none), 0);
        }
    }
}
