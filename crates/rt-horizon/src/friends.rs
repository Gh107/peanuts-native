// SPDX-License-Identifier: GPL-3.0-only
//! Local play history from hle_friends.c. The host records nothing, but a local
//! session needs a stable registration key per user and player ID.
pub(crate) const FAIL: u32 = 0x2a2;

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_friend_add(has_node: bool) -> u32 {
    if has_node { 0 } else { FAIL }
}

/// # Safety
/// A non-null uid supplies 16 bytes and out receives 64. The callback fills
/// a 16-byte player ID when available, otherwise it leaves the zeros alone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_friend_key(
    out: *mut u8,
    uid: *const u8,
    local: i32,
    read_id: unsafe extern "C" fn(*mut u8) -> i32,
) -> u32 {
    if out.is_null() || uid.is_null() {
        return FAIL;
    }
    let user = unsafe { uid.cast::<[u8; 16]>().read() };
    if user == [0; 16] {
        return FAIL;
    }
    let mut player = [0; 16];
    unsafe {
        read_id(player.as_mut_ptr());
    }
    // Command 10700: type, low bit of the bool, UUID at +16, unused MAC at +32.
    let mut key = [0; 64];
    key[..2].copy_from_slice(&[1, 1]);
    key[4] = (local & 1) as u8;
    for (dst, seed) in key[16..32]
        .chunks_exact_mut(8)
        .zip([0xcbf29ce484222325u64, 0x84222325cbf29ce4])
    {
        let hash = user
            .iter()
            .chain(&player)
            .fold(seed, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
        dst.copy_from_slice(&hash.to_le_bytes());
    }
    unsafe {
        out.cast::<[u8; 64]>().write(key);
    }
    0
}

#[test]
fn local_history() {
    extern "C" fn absent(_: *mut u8) -> i32 {
        0
    }
    let mut out = [255; 64];
    let uid = [1; 16];
    assert_eq!(pn_hz_friend_add(false), FAIL);
    assert_eq!(pn_hz_friend_add(true), 0);
    unsafe {
        assert_eq!(
            pn_hz_friend_key(out.as_mut_ptr(), [0; 16].as_ptr(), 1, absent),
            FAIL
        );
        assert_eq!(out, [255; 64]);
        assert_eq!(
            pn_hz_friend_key(out.as_mut_ptr(), uid.as_ptr(), 257, absent),
            0
        );
    }
    assert_eq!(&out[..5], &[1, 1, 0, 0, 1]);
    assert_eq!(
        &out[16..32],
        &[
            181, 149, 249, 7, 34, 234, 33, 226, 212, 110, 35, 189, 161, 78, 46, 73
        ]
    );
    assert_eq!(&out[32..], &[0; 32]);
}
