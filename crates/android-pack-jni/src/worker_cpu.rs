// SPDX-License-Identifier: GPL-3.0-only
//! CPU policy for the standalone pack worker. The JNI crate runs its tests on the host.

pub(super) fn is_game(cmdline: &[u8]) -> bool {
    let name = cmdline.split(|&b| b == 0).next().unwrap();
    name.ends_with(b":game") && String::from_utf8_lossy(name).contains("dev.nxnative.android")
}

/// Bionic arm64 cpu_set_t has 1024 bits.
pub(super) fn cpu_mask(count: i32, game: bool, little: std::ops::RangeInclusive<i32>) -> [u64; 16] {
    let mut mask = [0u64; 16];
    for cpu in 0..count.min(1024) {
        if !game || little.contains(&cpu) {
            mask[cpu as usize / 64] |= 1 << (cpu % 64);
        }
    }
    mask
}

#[test]
fn game_process_name() {
    assert!(is_game(b"dev.nxnative.android.peanuts:game\0arg"));
    assert!(!is_game(b"dev.nxnative.android.peanuts:pack\0:game"));
    assert!(!is_game(b"other:game"));
    assert!(!is_game(b""));
}

#[test]
fn yield_and_restore() {
    assert_eq!(cpu_mask(8, true, 1..=2)[0], 0b110);
    assert_eq!(cpu_mask(8, false, 1..=2)[0], 0xff);
    assert_eq!(&cpu_mask(66, true, 63..=70)[..2], &[1 << 63, 3]);
}
