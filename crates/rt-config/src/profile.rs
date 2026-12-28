// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/peanuts/profile/profile_rt.c.
//! Generic host startup. The host serializes loads and overrides before any reader starts.

mod layout;
use layout::{Profile, SCHEMA};
use std::ffi::{CStr, c_char};
use std::{fs, ptr};

static mut SEED: Option<Box<[u8]>> = None;

fn validate(p: &Profile) -> Result<(), &'static CStr> {
    if p.magic != 0x504e5052 {
        return Err(c"profile: bad magic (not a profile.bin, or truncated)");
    }
    if p.schema != SCHEMA {
        return Err(c"profile: schema version does not match this host's (rebuild the pack with the matching gen_runtime_profile.py)");
    }
    for (count, cap) in [
        (p.nmod, p.modules.len()),
        (p.ndisplay_versions, p.display_versions.len()),
        (p.nwindow_fn, p.window_fn.len()),
        (p.nsubgroup_one_lane, p.subgroup_one_lane.len()),
        (p.nmesh_vegetation_cut, p.mesh_vegetation_cut.len()),
        (p.nmesh_prepass_cut, p.mesh_prepass_cut.len()),
        (p.nfps_steps, p.fps_steps.len()),
        (p.ndrs_ctl, p.drs_ctl.len()),
        (p.ncentroid_input, p.centroid_input.len()),
        (p.nd16_pass_end, p.d16_pass_end.len()),
    ] {
        if count as usize > cap {
            return Err(c"profile: a table row count is past this host's fixed capacity (corrupt or hostile profile.bin)");
        }
    }
    for row in &p.fps_steps[..p.nfps_steps as usize] {
        if row.nderef as usize > row.deref.len() || row.ptr_off > 1 << 32 {
            return Err(
                c"profile: a fps_steps row is out of range (corrupt or hostile profile.bin)",
            );
        }
    }
    // C consumers also inspect inactive rows. Never truncate a malformed build ID.
    for s in [
        &p.id[..],
        &p.name,
        &p.romfs_marker,
        &p.args,
        &p.env,
        &p.fastboot_env,
        &p.code_words,
        &p.romfs_subst,
        &p.ue_fps_cvar,
    ] {
        if !s.contains(&0) {
            return Err(
                c"profile: a scalar string field has no NUL terminator (corrupt profile.bin)",
            );
        }
    }
    if p.modules.iter().any(|s| !s.contains(&0)) {
        return Err(c"profile: a modules[] entry has no NUL terminator");
    }
    if p.display_versions
        .iter()
        .any(|r| !r.build.contains(&0) || !r.ver.contains(&0))
    {
        return Err(c"profile: a display_versions[] entry has no NUL terminator");
    }
    if p.window_fn.iter().any(|r| !r.build.contains(&0)) {
        return Err(c"profile: a window_fn[] entry has no NUL terminator");
    }
    if p.fps_steps.iter().any(|r| !r.build.contains(&0)) {
        return Err(c"profile: a fps_steps[] entry has no NUL terminator");
    }
    if p.drs_ctl.iter().any(|r| !r.build.contains(&0)) {
        return Err(c"profile: a drs_ctl[] entry has no NUL terminator");
    }
    Ok(())
}

fn read(path: &CStr, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{ErrorKind, Read};
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(path.to_bytes())
    };
    #[cfg(not(unix))]
    let path = path.to_str().map_err(|_| ErrorKind::InvalidInput)?;

    // Snapshot the length as the C loader did. A growing file or device may never reach EOF.
    let file = fs::File::open(path)?;
    let len = file.metadata()?.len().min(limit);
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

// SAFETY: all three entry points run exclusively during startup. Paths are C strings.
#[unsafe(no_mangle)]
unsafe extern "C" fn pn_profile_load(dst: *mut Profile, path: *const c_char) -> *const c_char {
    if dst.is_null() || path.is_null() {
        return c"profile: missing profile or path".as_ptr();
    }
    let Ok(bytes) = read(
        unsafe { CStr::from_ptr(path) },
        size_of::<Profile>() as u64 + 1,
    ) else {
        return c"profile: cannot read the title's profile.bin (DM_PROFILE_PATH / pack directory)"
            .as_ptr();
    };
    if bytes.len() != size_of::<Profile>() {
        return c"profile: size does not match this host's dm_game_profile_t (schema mismatch: rebuild the pack)".as_ptr();
    }
    // All fields are integers or arrays of integers. Copy padding too, as in the C loader.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
        validate(&*dst).err().map_or(ptr::null(), CStr::as_ptr)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pn_profile_env_overrides(dst: *mut Profile, msg: *mut c_char, n: usize) {
    let Some(p) = (unsafe { dst.as_mut() }) else {
        return;
    };
    let mut text = String::new();
    for (key, field) in [
        (c"DM_AVC_LOW_LATENCY", &mut p.avc_low_latency), // the MediaCodec H.264 decoder
        (c"DM_RENDER_COND", &mut p.render_cond),         // conditional rendering at replay
        (c"DM_TAIL_DECLARED_SIZES", &mut p.tail_declared_sizes), // storage buffer sizes
    ] {
        let value = unsafe { crate::pn_rt_env_get(key.as_ptr()) };
        if value.is_null() {
            continue;
        }
        *field = match unsafe { CStr::from_ptr(value) }.to_bytes() {
            b"0" => 0,
            b"1" => 1,
            _ => continue,
        };
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(key.to_str().unwrap());
        text.push('=');
        text.push(if *field == 0 { '0' } else { '1' });
    }
    if n > 0 && !msg.is_null() {
        let len = text.len().min(n - 1);
        // The caller provides n writable bytes, including the terminator.
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr(), msg.cast(), len);
            *msg.add(len) = 0;
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pn_profile_load_seed(
    out: *mut *const u8,
    len: *mut usize,
    path: *const c_char,
) -> *const c_char {
    if out.is_null() || len.is_null() {
        return c"profile: missing seed output".as_ptr();
    }
    unsafe {
        *out = ptr::null();
        *len = 0;
        SEED = None;
        if path.is_null() || *path == 0 {
            return ptr::null();
        }
        let Ok(bytes) = read(CStr::from_ptr(path), u64::MAX) else {
            return c"profile: the prewarm seed could not be read (DM_PROFILE_SEED): starting cold, the first run after this one will be slower to reach full speed".as_ptr();
        };
        if !bytes.is_empty() {
            let seed = bytes.into_boxed_slice();
            *out = seed.as_ptr();
            *len = seed.len();
            SEED = Some(seed);
        }
    }
    ptr::null()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> Profile {
        // A zeroed profile has empty strings, no rows and all switches off.
        let mut p: Profile = unsafe { std::mem::zeroed() };
        p.magic = 0x504e5052;
        p.schema = SCHEMA;
        p
    }

    #[test]
    fn rejects_invalid_header_counts_and_unterminated_inactive_rows() {
        let mut p = valid();
        assert!(validate(&p).is_ok());
        p.magic = 0;
        assert!(validate(&p).is_err());
        p = valid();
        p.schema ^= 1;
        assert!(validate(&p).is_err());
        p = valid();
        p.nfps_steps = u32::MAX;
        assert!(validate(&p).is_err());
        p = valid();
        p.display_versions.last_mut().unwrap().ver.fill(b'x');
        assert!(validate(&p).is_err());
    }

    #[test]
    fn every_string_needs_its_terminator() {
        fn check(what: &str, field: impl Fn(&mut Profile) -> &mut [u8]) {
            let mut p = valid();
            field(&mut p).fill(b'x');
            let said = validate(&p).unwrap_err().to_str().unwrap();
            assert!(said.contains(what), "{what}: {said}");
        }
        check("scalar", |p| &mut p.id);
        check("scalar", |p| &mut p.name);
        check("scalar", |p| &mut p.romfs_marker);
        check("scalar", |p| &mut p.args);
        check("scalar", |p| &mut p.env);
        check("scalar", |p| &mut p.fastboot_env);
        check("scalar", |p| &mut p.code_words);
        check("scalar", |p| &mut p.romfs_subst);
        check("scalar", |p| &mut p.ue_fps_cvar);
        check("modules[]", |p| p.modules.last_mut().unwrap());
        check("display_versions[]", |p| &mut p.display_versions[0].build);
        check("display_versions[]", |p| &mut p.display_versions[0].ver);
        check("window_fn[]", |p| {
            &mut p.window_fn.last_mut().unwrap().build
        });
        check("fps_steps[]", |p| {
            &mut p.fps_steps.last_mut().unwrap().build
        });
        check("drs_ctl[]", |p| &mut p.drs_ctl.last_mut().unwrap().build);
    }

    #[test]
    fn fps_limits_are_inclusive_and_apply_to_active_rows_only() {
        let mut p = valid();
        p.fps_steps[0].ptr_off = 1 << 32;
        p.fps_steps[0].nderef = 3;
        p.nfps_steps = 1;
        assert!(validate(&p).is_ok());
        p.fps_steps[0].nderef += 1;
        assert!(validate(&p).is_err());
        p.fps_steps[0].nderef = 0;
        p.fps_steps[0].ptr_off += 1;
        assert!(validate(&p).is_err());
        p.nfps_steps = 0;
        assert!(validate(&p).is_ok());
    }

    #[test]
    fn loading_rejects_a_short_file_and_overrides_use_the_runtime_snapshot() {
        let key = c"DM_AVC_LOW_LATENCY".as_ptr();
        let mut msg = [0; 256];
        let mut profile = valid();
        unsafe {
            assert!(!pn_profile_load(&mut profile, ptr::null()).is_null());
            assert!(!pn_profile_load(&mut profile, c"Cargo.toml".as_ptr()).is_null());
            crate::pn_rt_env_set_override(key, c"1".as_ptr());
            pn_profile_env_overrides(&mut profile, ptr::null_mut(), 16);
            pn_profile_env_overrides(&mut profile, msg.as_mut_ptr(), msg.len());
            let enabled = profile.avc_low_latency;
            crate::pn_rt_env_set_override(key, ptr::null());
            assert_eq!(enabled, 1);
            assert!(
                CStr::from_ptr(msg.as_ptr())
                    .to_bytes()
                    .starts_with(b"DM_AVC_LOW_LATENCY=1")
            );
        }
    }

    #[test]
    fn reads_only_the_requested_prefix() {
        assert_eq!(read(c"Cargo.toml", 4).unwrap(), b"[pac");
        #[cfg(unix)]
        assert!(read(c"/dev/zero", u64::MAX).unwrap().is_empty());
    }

    #[test]
    fn seed_reload_clears_previous_bytes_even_on_failure() {
        let path = std::path::Path::new("Cargo.toml");
        let file = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let expected = fs::read(path).unwrap();
        let missing = std::ffi::CString::new(path.join("missing").to_str().unwrap()).unwrap();
        let (mut data, mut len) = (ptr::null(), 0);
        unsafe {
            assert!(pn_profile_load_seed(&mut data, &mut len, file.as_ptr()).is_null());
            assert_eq!(std::slice::from_raw_parts(data, len), expected);
            assert!(!pn_profile_load_seed(&mut data, &mut len, missing.as_ptr()).is_null());
            assert!(data.is_null() && len == 0);
            assert!(pn_profile_load_seed(&mut data, &mut len, ptr::null()).is_null());
            assert!(pn_profile_load_seed(&mut data, &mut len, c"".as_ptr()).is_null());
        }
    }
}
