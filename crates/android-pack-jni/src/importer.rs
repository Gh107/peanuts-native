// Peanuts Native - the importer's JNI
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `dev.peanuts.importer.Native`: the app's calls into the importer (`archives::import`). Each gives 0, or -1 with `lastError` set, which each thread has of its
//! own (`probe` and `readRomfsFile`: null). Every export catches a panic and answers as for an error.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use archives::import::{self, Request, Take};
use archives::nx::direct::DirectRomfs;
use jni_sys::{jboolean, jbyteArray, jclass, jint, jlong, jmethodID, jobject, jobjectArray, jstring, jvalue, JNIEnv};

use crate::jvm;

/// The most one read of a game played from its NSP or XCI files gives
const ROMFS_READ_MAX: usize = 16 << 20;

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn told(why: String) {
    if import::debug() {
        eprintln!("nximport: {why}");
    }
    LAST_ERROR.set(why);
}

/// What `run` gives, or `failed` with the reason kept for lastError
fn answer<T>(failed: T, run: impl FnOnce() -> Result<T, String>) -> T {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(v)) => v,
        Ok(Err(why)) => {
            told(why);
            failed
        }
        Err(_) => {
            told("internal error in the importer".into());
            failed
        }
    }
}

fn done(r: archives::nx::Result<()>) -> Result<jint, String> {
    r.map(|()| 0).map_err(|e| e.0)
}

/// # Safety
/// `env` is the calling thread's, `s` a local reference of this call or null.
unsafe fn path(env: *mut JNIEnv, s: jstring) -> Result<PathBuf, String> {
    unsafe { jvm::string(env, s) }.map(PathBuf::from)
}

/// The strings of a Java array, null for none; a null among them is left out
///
/// # Safety
/// As `path`.
unsafe fn strings(env: *mut JNIEnv, a: jobjectArray) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    if a.is_null() {
        return Ok(out);
    }
    unsafe {
        let f = &(**env).v1_1;
        for i in 0..(f.GetArrayLength)(env, a) {
            let s = (f.GetObjectArrayElement)(env, a, i);
            if !s.is_null() {
                let text = jvm::string(env, s);
                (f.DeleteLocalRef)(env, s);
                out.push(text?);
            }
        }
    }
    Ok(out)
}

/// The caller's `Progress`, called on its own thread. One that throws does not stop the importer
struct Callback {
    env: *mut JNIEnv,
    to: jobject,
    on: jmethodID,
}

impl Callback {
    /// # Safety
    /// As `path`; `to` a `Progress` or null.
    unsafe fn new(env: *mut JNIEnv, to: jobject) -> Self {
        let mut on = null_mut();
        if !to.is_null() {
            unsafe {
                let f = &(**env).v1_1;
                let class = (f.GetObjectClass)(env, to);
                on = (f.GetMethodID)(env, class, c"on".as_ptr(), c"(Ljava/lang/String;JJ)V".as_ptr());
                if on.is_null() {
                    (f.ExceptionClear)(env);
                }
            }
        }
        Callback { env, to, on }
    }

    fn call(&self, step: &str, bytes: u64, total: u64) {
        if self.on.is_null() {
            return;
        }
        // SAFETY: the call this belongs to is still running on its thread, so its references hold
        unsafe {
            let f = &(**self.env).v1_1;
            let s = jvm::new_string(self.env, step);
            let long = |n: u64| jvalue { j: jlong::try_from(n).unwrap_or(jlong::MAX) };
            let args = [jvalue { l: s }, long(bytes), long(total)];
            (f.CallVoidMethodA)(self.env, self.to, self.on, args.as_ptr());
            if !s.is_null() {
                (f.DeleteLocalRef)(self.env, s);
            }
            if ((**self.env).v1_2.ExceptionCheck)(self.env) {
                (f.ExceptionClear)(self.env);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_keys(env: *mut JNIEnv, _cls: jclass, prod_keys: jstring) -> jint {
    // SAFETY: this call's own env and reference
    answer(-1, || done(import::load_keys(&unsafe { path(env, prod_keys) }?)))
}

/// A JSON array with an object for each title
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_probe(env: *mut JNIEnv, _cls: jclass, file: jstring) -> jstring {
    answer(null_mut(), || {
        // SAFETY: as keys
        let file = unsafe { path(env, file) }?;
        let titles = import::probe(&file, 0).map_err(|e| e.0)?;
        let titles: Vec<_> = titles
            .iter()
            .map(|t| {
                serde_json::json!({
                    "title_id": format!("{:016x}", t.title_id),
                    "app_id": format!("{:016x}", t.app_id),
                    "kind": t.kind as u8,
                    "version": t.version,
                    "programs": t.programs,
                    "has_data": t.has_data,
                    "name": String::from_utf8_lossy(&t.name),
                    "publisher": String::from_utf8_lossy(&t.publisher),
                    "size": t.size,
                    "unpack": t.unpack,
                    "check": 0,
                })
            })
            .collect();
        // SAFETY: as keys
        Ok(unsafe { jvm::new_string(env, &serde_json::Value::Array(titles).to_string()) })
    })
}

/// `title_id` may be null: the first title with an icon
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_icon(
    env: *mut JNIEnv,
    _cls: jclass,
    file: jstring,
    title_id: jstring,
    png: jstring,
) -> jint {
    // SAFETY: as keys
    answer(-1, || unsafe {
        let (file, png) = (path(env, file)?, path(env, png)?);
        let id = if title_id.is_null() { None } else { Some(jvm::string(env, title_id)?) };
        done(import::icon(&file, id.as_deref(), 0, &png))
    })
}

/// `update`: below 0 every one, 0 none, else only this version; `without`: the add-ons left out (dev.peanuts.build.FileChoice)
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_writeNup(
    env: *mut JNIEnv,
    _cls: jclass,
    out: jstring,
    inputs: jobjectArray,
    base_title_id: jstring,
    update: jlong,
    without: jobjectArray,
    progress: jobject,
) -> jint {
    // SAFETY: as keys
    answer(-1, || unsafe {
        let (out, base) = (path(env, out)?, jvm::string(env, base_title_id)?);
        let inputs: Vec<PathBuf> = strings(env, inputs)?.into_iter().map(PathBuf::from).collect();
        let without = strings(env, without)?;
        let cb = Callback::new(env, progress);
        let request = Request {
            out: &out,
            inputs: &inputs,
            base_title_id: &base,
            take: Take::new(update, without.iter().map(|s| s.as_str())),
            program: 0,
            keep_base: false,
        };
        done(import::write_nup(&request, &mut |step, bytes, total| cb.call(step, bytes, total)))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_extractExefs(
    env: *mut JNIEnv,
    _cls: jclass,
    out_dir: jstring,
    inputs: jobjectArray,
    base_title_id: jstring,
    progress: jobject,
) -> jint {
    // SAFETY: as keys
    answer(-1, || unsafe {
        let (out, base) = (path(env, out_dir)?, jvm::string(env, base_title_id)?);
        let inputs: Vec<PathBuf> = strings(env, inputs)?.into_iter().map(PathBuf::from).collect();
        let cb = Callback::new(env, progress);
        done(import::extract_exefs(&out, &inputs, &base, &mut |step, bytes, total| cb.call(step, bytes, total)))
    })
}

/// At most `max` bytes of a file of the RomFS that the dumps of `spec` hold. NspDirect.readRomfsFileOrFail knows "<spec>: <path> not found"
fn romfs_file(spec: &str, rel: &str, max: usize) -> Result<Vec<u8>, String> {
    let keys = import::romfs_keys().map_err(|e| e.0)?;
    let r = DirectRomfs::open(spec, &keys).map_err(|e| e.0)?;
    let file = r.find(rel.as_bytes()).filter(|&i| r.entries[i].is_dir == 0);
    let i = file.ok_or_else(|| format!("{spec}: {rel} not found"))?;
    let size = usize::try_from(r.entries[i].size).unwrap_or(usize::MAX);
    let mut b = vec![0; size.min(max)];
    let n = r.read(i, 0, &mut b).map_err(|e| e.0)?;
    b.truncate(n);
    Ok(b)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_readRomfsFile(
    env: *mut JNIEnv,
    _cls: jclass,
    spec: jstring,
    rel_path: jstring,
    max_bytes: jint,
) -> jbyteArray {
    // SAFETY: as keys; the array has the length of the bytes put into it
    answer(null_mut(), || unsafe {
        let (spec, rel) = (jvm::string(env, spec)?, jvm::string(env, rel_path)?);
        if max_bytes <= 0 {
            return Ok(null_mut());
        }
        let b = romfs_file(&spec, &rel, ROMFS_READ_MAX.min(max_bytes as usize))?;
        let f = &(**env).v1_1;
        let a = (f.NewByteArray)(env, b.len() as jint);
        if !a.is_null() && !b.is_empty() {
            (f.SetByteArrayRegion)(env, a, 0, b.len() as jint, b.as_ptr().cast());
        }
        Ok(a)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_firmwareFonts(
    env: *mut JNIEnv,
    _cls: jclass,
    firmware: jstring,
    out_dir: jstring,
) -> jint {
    // SAFETY: as keys
    answer(-1, || unsafe {
        let (firmware, out) = (path(env, firmware)?, path(env, out_dir)?);
        done(import::firmware_fonts(Path::new(&firmware), &out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_lastError(env: *mut JNIEnv, _cls: jclass) -> jstring {
    let why = LAST_ERROR.with_borrow(|s| s.clone());
    // SAFETY: as keys
    catch_unwind(AssertUnwindSafe(|| unsafe { jvm::new_string(env, &why) })).unwrap_or(null_mut())
}

/// The writer's reader threads; 0: the online CPUs, at most 6
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_setThreads(_env: *mut JNIEnv, _cls: jclass, n: jint) {
    import::set_threads(usize::try_from(n).unwrap_or(0));
}

/// Stop (issue #149), from any thread: a running writeNup returns -1 within a second. false before an import starts
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_importer_Native_cancel(_env: *mut JNIEnv, _cls: jclass, on: jboolean) {
    import::cancel(on);
}
