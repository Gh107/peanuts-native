// SPDX-License-Identifier: GPL-3.0-only
//! Smoother next start as the quick menu's Peanuts tab sees it (`dev.peanuts.shaders.HostWatch` through `dev.peanuts.Bridge`):
//! what this run learned, what the next start makes ahead, and the switch while the game runs. The list is `rt-pso`'s
//! (`prewarm`), the pipelines made from it are [`super::prewarm`]'s.

use super::prewarm::pn_vkb_ahead_watch;
use jni_sys::{JNI_FALSE, JNI_TRUE, JNIEnv, jboolean, jclass, jintArray};
use rt_pso::prewarm::pn_prewarm_learn;

const NUMBERS: usize = 5;

/// `Bridge.shaderWatch(int[] out)`: the list (1 kept, 0 none, -1 not read yet), the pipelines learned this run, those made
/// ahead at the next start on this driver, the list's records, and those made ahead at this start of what the runs before
/// used. False, with `out` untouched, when it has no room for them.
///
/// # Safety
/// The VM supplies the current thread's environment and a local int array or null.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_shaderWatch(
    env: *mut JNIEnv,
    _: jclass,
    out: jintArray,
) -> jboolean {
    if out.is_null() {
        return JNI_FALSE;
    }
    let mut numbers = [0; NUMBERS];
    // SAFETY: the VM owns out, which holds at least the numbers written.
    unsafe {
        let vm = *env;
        if ((*vm).v1_1.GetArrayLength)(env, out) < NUMBERS as i32 {
            return JNI_FALSE;
        }
        pn_vkb_ahead_watch(numbers.as_mut_ptr());
        ((*vm).v1_1.SetIntArrayRegion)(env, out, 0, NUMBERS as i32, numbers.as_ptr());
    }
    JNI_TRUE
}

/// `Bridge.shaderWatchLearn(boolean on)`: learning turned while the game runs. It wins over `PN_SHADERWATCH`, also when that
/// is read later; what this start made ahead stays.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_shaderWatchLearn(
    _env: *mut JNIEnv,
    _: jclass,
    on: jboolean,
) -> jboolean {
    pn_prewarm_learn(on);
    JNI_TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use jni_sys::{JNINativeInterface_, jarray, jint, jsize};
    use rt_pso::prewarm::{learning, pn_prewarm_learning};
    use std::mem::MaybeUninit;
    use std::ptr::null_mut;

    // A Java array here is a Vec, and the environment has the two functions the bridge calls.
    unsafe extern "system" fn length(_: *mut JNIEnv, array: jarray) -> jsize {
        unsafe { &*array.cast::<Vec<jint>>() }.len() as jsize
    }

    unsafe extern "system" fn set(
        _: *mut JNIEnv,
        array: jintArray,
        start: jsize,
        n: jsize,
        from: *const jint,
    ) {
        let (array, from) = unsafe {
            let from = std::slice::from_raw_parts(from, n as usize);
            (&mut *array.cast::<Vec<jint>>(), from)
        };
        array[start as usize..][..n as usize].copy_from_slice(from);
    }

    fn watch(array: Option<&mut Vec<jint>>) -> jboolean {
        let mut vm = MaybeUninit::<JNINativeInterface_>::uninit();
        unsafe {
            (&raw mut (*vm.as_mut_ptr()).v1_1.GetArrayLength).write(length);
            (&raw mut (*vm.as_mut_ptr()).v1_1.SetIntArrayRegion).write(set);
        }
        let mut env: JNIEnv = vm.as_ptr();
        let array = array.map_or(null_mut(), |a| std::ptr::from_mut(a).cast());
        unsafe { Java_dev_peanuts_Bridge_shaderWatch(&mut env, null_mut(), array) }
    }

    #[test]
    fn a_list_not_read_yet_is_unknown() {
        let mut out = vec![7; 6];
        assert_eq!(watch(Some(&mut out)), JNI_TRUE);
        assert_eq!(out, [-1, 0, 0, 0, 0, 7]);
    }

    #[test]
    fn an_array_without_room_is_left_alone() {
        let mut out = vec![7; 4];
        assert_eq!(watch(Some(&mut out)), JNI_FALSE);
        assert_eq!(out, [7; 4]);
        assert_eq!(watch(None), JNI_FALSE);
    }

    #[test]
    fn the_menu_wins_over_the_switch_read_later() {
        for on in [true, false] {
            let answer = Java_dev_peanuts_Bridge_shaderWatchLearn(null_mut(), null_mut(), on);
            assert_eq!((answer, learning()), (JNI_TRUE, on));
            assert_eq!(pn_prewarm_learning(!on), on);
        }
    }
}
