// Peanuts Native - the on-screen controls without a game
// SPDX-License-Identifier: GPL-3.0-only
//! `dev.peanuts.app.TouchTry`: the host's own touch code, so that Settings' preview and the layout editor's Try press the
//! controls exactly as a game does. One state for each view, in a direct buffer of the caller's that `init` fills first.

use std::ptr;

use jni_sys::{jboolean, jclass, jfloat, jfloatArray, jint, jlongArray, jobject, JNIEnv};

#[allow(dead_code)] // what only the host asks
#[path = "../../rt-horizon/src/touch_controls.rs"]
mod touch_controls;
use touch_controls::{Feel, PnTouchControl, TouchControls, PN_TOUCH_CONTROLS};

/// The buffer's state; null for a buffer that is not direct.
unsafe fn state(env: *mut JNIEnv, buffer: jobject) -> *mut TouchControls {
    // SAFETY: the JVM's environment and one of its objects.
    unsafe { ((**env).v1_4.GetDirectBufferAddress)(env, buffer) }.cast()
}
/// Runs `with` on the state `init` made.
unsafe fn with_state(env: *mut JNIEnv, buffer: jobject, with: impl FnOnce(&mut TouchControls)) {
    // SAFETY: `init` filled the buffer, which lives through the call and which one thread, the view's, uses.
    if let Some(state) = unsafe { state(env, buffer).as_mut() } {
        with(state);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_app_TouchTry_size(_env: *mut JNIEnv, _cls: jclass) -> jint {
    size_of::<TouchControls>() as jint
}

/// # Safety
/// The JVM's call, here and below.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_app_TouchTry_init(env: *mut JNIEnv, _cls: jclass, buffer: jobject) {
    // SAFETY: `size` bytes, which the JVM aligns to 8.
    unsafe {
        let state = state(env, buffer);
        if !state.is_null() {
            ptr::write(state, TouchControls::new());
        }
    }
}

/// # Safety
/// As `init`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_app_TouchTry_tune(
    env: *mut JNIEnv,
    _cls: jclass,
    buffer: jobject,
    pair: jint,
    diagonal: jint,
    slide: jboolean,
    method: jint,
    contact: jint,
) {
    let feel = Feel { pair, diagonal, dpad_slide: slide, method, contact };
    // SAFETY: the caller's contract.
    unsafe { with_state(env, buffer, |t| t.tune(feel)) };
}

/// A layout for a `w` x `h` view: six floats for each control, as `Native.touchControlsSet` takes them; every finger on the
/// layout before is let go.
///
/// # Safety
/// As `init`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_app_TouchTry_set(
    env: *mut JNIEnv,
    _cls: jclass,
    buffer: jobject,
    w: jfloat,
    h: jfloat,
    controls: jfloatArray,
) {
    let mut values = [[0f32; 6]; PN_TOUCH_CONTROLS];
    // SAFETY: the JVM's array, and room for what is asked of it.
    let n = unsafe {
        let f = &(**env).v1_1;
        let n = ((f.GetArrayLength)(env, controls) as usize / 6).min(PN_TOUCH_CONTROLS);
        (f.GetFloatArrayRegion)(env, controls, 0, n as jint * 6, values.as_mut_ptr().cast());
        n
    };
    let own = values.map(|[kind, buttons, stick, x, y, r]| PnTouchControl {
        kind: kind as i32,
        buttons: buttons as u64,
        stick: stick as i32,
        x,
        y,
        r,
        ..PnTouchControl::default()
    });
    // SAFETY: the caller's contract.
    unsafe {
        with_state(env, buffer, |t| {
            t.screen = (w, h);
            t.set_layout(&own[..n]);
            if n == 0 {
                t.hide_all(); // every control hidden: none, not the host's own default layout
            }
        })
    };
}

/// After each `set`.
///
/// # Safety
/// As `init`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_app_TouchTry_dpadShape(
    env: *mut JNIEnv,
    _cls: jclass,
    buffer: jobject,
    i: jint,
    wide: jfloat,
    tall: jfloat,
    centre: jboolean,
) {
    // SAFETY: the caller's contract.
    unsafe { with_state(env, buffer, |t| _ = t.shape_dpad(i, wide, tall, centre)) };
}

/// # Safety
/// As `init`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_app_TouchTry_touch(
    env: *mut JNIEnv,
    _cls: jclass,
    buffer: jobject,
    action: jint,
    id: jint,
    x: jfloat,
    y: jfloat,
    size: jfloat,
) {
    // SAFETY: the caller's contract.
    unsafe { with_state(env, buffer, |t| _ = t.event(action, id, x, y, size)) };
}

/// What each control holds and the sticks' tilt (left x and y, right x and y), as `Native.touchControlsState`.
///
/// # Safety
/// As `init`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_app_TouchTry_state(
    env: *mut JNIEnv,
    _cls: jclass,
    buffer: jobject,
    pressed: jlongArray,
    sticks: jfloatArray,
) {
    // SAFETY: the caller's contract; the JVM checks its arrays' room.
    unsafe {
        with_state(env, buffer, |t| {
            let f = &(**env).v1_1;
            (f.SetLongArrayRegion)(env, pressed, 0, PN_TOUCH_CONTROLS as jint, t.pressed.as_ptr().cast());
            (f.SetFloatArrayRegion)(env, sticks, 0, 4, t.tilt.as_ptr().cast());
        })
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The preview's buffer is only as good as 8 bytes, and nothing in it is dropped.
    #[test]
    fn the_state_fits_a_direct_buffer() {
        assert!(align_of::<TouchControls>() <= 8);
        assert!(!std::mem::needs_drop::<TouchControls>());
    }
}
