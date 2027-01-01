// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Programs: `nvnProgramSetShaders`, and what of a program the replay is told. Their keys and the copies binds name:
//! [`crate::programs`].

use super::submit::submission;
use super::{backtrace, olog, shader_pools};
use crate::device_info::nvn_new_serial;
use crate::profile::profile;
use crate::programs::*;
use crate::record::{PnNvnImpl, implementations, log_first};
use rt_config::log::{Hex, log};
use rt_config::nvn::{shaders_dumped, traced_shaders};
use rt_ir::objects::{PnNvnProgram, PnNvnShaderData};
use std::ffi::{CStr, c_int, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;

unsafe extern "C" {
    // vka_exec.c, rt-vk-backend diag/host/replay_shaders.rs
    fn gpb_prog_forget(p: *const PnNvnProgram, serial: u64);
    fn gpb_prog_release(p: *mut PnNvnProgram);
    fn gpb_prog_prefetch(p: *const PnNvnProgram);
    // vka_mem.c
    fn gpb_addr(at: u64, size: u64, buffer: *mut *mut c_void, offset: *mut u64) -> c_int;
    /// rt-vk-backend (`diag/host/tf.rs`) notes what a control section says its shader captures by transform feedback, where the shader's key is made:
    /// the section is only guaranteed valid during `SetShaders`.
    fn nvn_tf_ctl_note(key: *const u8, control: *const c_void);
}

type Key = [u8; 8];

unsafe extern "C" fn initialize(p: *mut PnNvnProgram, _device: *mut c_void) -> u8 {
    // SAFETY: the game's object.
    unsafe {
        p.write_bytes(0, 1);
        (*p).magic = PnNvnProgram::MAGIC;
    }
    1
}

unsafe extern "C" fn finalize(p: *mut PnNvnProgram) {
    // SAFETY: the game's object.
    unsafe {
        // The queues' bindings lose the serial only with the object that owns its keys: a copy's finalize leaves them to it.
        let serial = if pn_nvn_prog_owns(p) { (*p).serial } else { 0 };
        let submission = submission();
        gpb_prog_forget(p, serial);
        drop(submission);
        gpb_prog_release(p);
        (*p).magic = 0;
        pn_nvn_prog_drop(p);
    }
}

/// Whether the host can read a stage's code: it is in a memory pool, or in a shader-code pool that was not placed.
fn code_there(at: u64, size: u32) -> bool {
    let (mut buffer, mut offset) = (null_mut(), 0);
    // SAFETY: room for the answers.
    size != 0
        && (unsafe { gpb_addr(at, size.into(), &mut buffer, &mut offset) } != 0
            || shader_pools::code_readable(at, size.into()))
}

/// A stage's key. With `placed`, only when its code lies in a memory pool: Super Mario Bros. Wonder sets some programs with an
/// address that is not mapped yet, and fills it in before the first draw.
///
/// # Safety
/// The stage's control section is null or readable, and without `placed` so is its code.
unsafe fn key_of(stage: &PnNvnShaderData, placed: bool) -> Option<Key> {
    if stage.control.is_null() {
        return None;
    }
    // SAFETY: the caller's contract.
    unsafe {
        let code = pn_nvn_stage_code(stage);
        if placed && !code_there(stage.data, code) {
            return None;
        }
        let (skip, mut key) = (profile(), Key::default());
        let (at, size) = (skip.key_skip_offset, skip.key_skip_length);
        pn_nvn_stage_key(stage, code, at, size, key.as_mut_ptr());
        Some(key)
    }
}

/// A stage's shader key: `SetShaders` made it, or it is made here the first time it is asked for. 0: no such stage.
///
/// # Safety
/// As for [`pn_nvn_prog_key`].
#[unsafe(no_mangle)]
unsafe extern "C" fn prog_key(p: *const PnNvnProgram, stage: u32, key: *mut u8) -> c_int {
    // SAFETY: the caller's contract.
    unsafe {
        if pn_nvn_prog_key(p, stage, key) {
            return 1;
        }
        if stage >= (*p).nstage.min(6) {
            return 0;
        }
        let sd = (*p).sd[stage as usize];
        let Some(made) = key_of(&sd, false) else {
            return 0;
        };
        key.copy_from_nonoverlapping(made.as_ptr(), made.len());
        nvn_tf_ctl_note(key, sd.control);
        pn_nvn_prog_key_made(p, stage, key);
    }
    1
}

/// `DM_NVN_PROGTRACE`: who sets a shader.
fn trace(key: &Key, stage: &PnNvnShaderData) {
    static TRACED: OnceLock<Option<&CStr>> = OnceLock::new();
    let Some(traced) = TRACED.get_or_init(traced_shaders) else {
        return;
    };
    let key: String = key.iter().map(|b| format!("{b:02x}")).collect();
    if traced.to_string_lossy().contains(&key) {
        log(format_args!(
            "[nvn] ProgramSetShaders key={key} control={:p} code={}",
            stage.control,
            Hex(stage.data)
        ));
        backtrace();
    }
}

/// `DM_NVN_SHDUMP`: a copy of a stage's control section that stays.
///
/// # Safety
/// `control` must point to a control section.
unsafe fn kept_section(control: *const c_void) -> *const c_void {
    let copy = Box::leak(Box::new([0u64; 0x880 / 8]));
    let to = copy.as_mut_ptr().cast::<u8>();
    // SAFETY: the caller's contract.
    unsafe { to.copy_from_nonoverlapping(control.cast(), pn_nvn_ctl_size(control) as usize) };
    to.cast()
}

unsafe extern "C" fn set_shaders(
    p: *mut PnNvnProgram,
    n: c_int,
    stages: *const PnNvnShaderData,
) -> u8 {
    if !(0..=6).contains(&n) {
        log(format_args!("[RED] ProgramSetShaders stage count {n}"));
        return 0;
    }
    // SAFETY: the game's object and stages.
    unsafe {
        // The old serial's keys go as the replay's entry does.
        gpb_prog_release(p);
        pn_nvn_prog_drop(p);
        (*p).nstage = n as u32;
        let own = (&raw mut (*p).sd).cast::<PnNvnShaderData>();
        own.copy_from(stages, n as usize);
        (*p).serial = nvn_new_serial();
        // The keys are made now: the control sections are only guaranteed valid during this call, while the code lies in a
        // memory pool and stays as long as the program is in use.
        static DUMPED: OnceLock<bool> = OnceLock::new();
        let dumped = *DUMPED.get_or_init(shaders_dumped);
        let (mut keys, mut made) = ([Key::default(); 6], 0u8);
        for (i, key) in keys[..n as usize].iter_mut().enumerate() {
            let stage = own.add(i).read();
            if let Some(found) = key_of(&stage, true) {
                *key = found;
                made |= 1 << i;
                nvn_tf_ctl_note(key.as_ptr(), stage.control);
                trace(key, &stage);
            }
            if dumped && !stage.control.is_null() {
                (*own.add(i)).control = kept_section(stage.control);
            }
        }
        pn_nvn_prog_set(p, true, keys.as_ptr(), made);
        let first = if n != 0 { (*p).sd[0].data } else { 0 };
        olog!("ProgramSetShaders {p:p} n={n} data0={}", Hex(first));
        // Its libraries load in the background now, not at its first draw.
        gpb_prog_prefetch(p);
    }
    1
}

unsafe extern "C" fn set(p: *mut PnNvnProgram, n: i32, stages: *const PnNvnShaderData) -> bool {
    // SAFETY: the caller's contract.
    unsafe { set_shaders(p, n, stages) != 0 }
}

/// NVN 55: each stage has 8 bytes more, filled from Super Mario Bros. Wonder main+0x1074ff0. The host tells stages apart by the
/// control section and has no use for them.
unsafe extern "C" fn set_shaders_ext(
    p: *mut PnNvnProgram,
    n: c_int,
    stages: *const PnNvnShaderDataExt,
) -> u8 {
    // SAFETY: the game's object and stages.
    unsafe { pn_nvn_prog_set_extended(p, n, stages, set) }.into()
}

/// NVN2 creates programs from a builder (Donkey Kong Bananza).
unsafe extern "C" fn initialize_from(p: *mut PnNvnProgram, b: *const PnNvnProgramBuilder) -> u8 {
    // SAFETY: the game's objects.
    unsafe { pn_nvn_prog_builder_init(p, b, Some(set)) }.into()
}

/// NVN 53: whether the fragment shader runs once per sample of a multisampled target. Metroid Prime Remastered sets it on its
/// programs (modes 0, 1 and 2, from CGraphicsDeviceContext's sample shading state). The mode is not applied: a shader runs per
/// sample where it reads the sample index (what `PIXLD.MYINDEX` becomes) or interpolates at a sample. On the single-sample
/// targets met so far the two agree.
unsafe extern "C" fn set_sample_shading(_: *mut PnNvnProgram, mode: c_int) -> u8 {
    log_first!(
        1,
        "[nvn] nvnProgramSetSampleShading mode {mode}: Metal shades per sample only where the shader reads the sample index"
    );
    1
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnProgramInitialize" => initialize,
    c"nvnProgramFinalize" => finalize,
    c"nvnProgramSetShaders" => set_shaders,
    c"nvnProgramSetShadersExt" => set_shaders_ext,
    c"nvnProgramBuilderSetDefaults" => pn_nvn_prog_builder_defaults,
    c"nvnProgramBuilderSetDevice" => pn_nvn_prog_builder_set_device,
    c"nvnProgramBuilderSetShaders" => pn_nvn_prog_builder_set_shaders,
    c"nvnProgramInitializeFromBuilder" => initialize_from,
    c"nvnProgramSetSampleShading" => set_sample_shading,
};
