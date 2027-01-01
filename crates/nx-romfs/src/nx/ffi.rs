//! Shared C/Python and JVM entry points. A handle owns a reference to an
//! immutable view. Callers keep that reference alive until reads have ended.
use super::{View, index, invalid};
use jni_sys::{JNIEnv, jbyteArray, jclass, jstring};
use std::{
    ffi::{CStr, c_char},
    fs::File,
    io,
    path::Path,
    sync::Arc,
};

pub(super) fn guard<T>(f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(invalid("NX operation failed")))
}

pub(super) unsafe fn error(dst: *mut c_char, len: usize, err: io::Error) {
    if !dst.is_null() && len > 0 {
        let msg = err.to_string();
        let n = msg.len().min(len - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(msg.as_ptr(), dst.cast(), n);
            *dst.add(n) = 0;
        }
    }
}

// SAF paths are /proc/self/fd numbers which may be reused. The inode and
// timestamp distinguish generations even when the descriptor number repeats.
fn open(path: &Path) -> io::Result<Arc<View>> {
    open_file(File::open(path)?)
}

// Metadata, the catalog and all subsequent reads must refer to one inode,
// even if an import atomically replaces the path while the mount is opening.
pub(super) fn open_file(file: File) -> io::Result<Arc<View>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        use std::sync::{Mutex, Weak};
        type Key = (u64, u64, u64, i64, i64, i64, i64);
        static LAST: Mutex<Option<(Key, Weak<View>)>> = Mutex::new(None);
        let m = file.metadata()?;
        let key = (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        );
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        // Share overlapping mounts without keeping an unlinked game alive.
        if let Some((k, v)) = last.as_ref()
            && key == *k
            && let Some(view) = v.upgrade()
        {
            return Ok(view);
        }
        let view = Arc::new(index::mount(file)?);
        *last = Some((key, Arc::downgrade(&view)));
        Ok(view)
    }
    #[cfg(not(unix))]
    {
        index::mount(file).map(Arc::new)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_open(
    path: *const c_char,
    size: *mut u64,
    why: *mut c_char,
    len: usize,
) -> *const View {
    match guard(|| {
        open(Path::new(
            unsafe { CStr::from_ptr(path) }.to_str().map_err(invalid)?,
        ))
    }) {
        Ok(view) => {
            unsafe { *size = view.len };
            Arc::into_raw(view)
        }
        Err(e) => {
            unsafe { error(why, len, e) };
            std::ptr::null()
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_read(view: *const View, offset: u64, dst: *mut u8, len: usize) -> i32 {
    if len == 0 {
        return 1;
    }
    // 1 for success, 0 for a format error, negative errno for failed file I/O.
    use archives::nx::read_at::{clear_os_error, last_os_error};
    clear_os_error();
    if guard(|| unsafe { (&*view).copy(offset, std::slice::from_raw_parts_mut(dst, len)) }).is_ok()
    {
        1
    } else {
        -last_os_error()
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_close(view: *const View) {
    if !view.is_null() {
        unsafe { drop(Arc::from_raw(view)) }
    }
}

// JNI functions borrow only references belonging to this invocation. The Java
// Source owns one strong reference, released exactly once from close().
unsafe fn throw(env: *mut JNIEnv, e: io::Error) {
    unsafe {
        if ((**env).v1_2.ExceptionCheck)(env) {
            return;
        }
        let j = &(**env).v1_1;
        let class = (j.FindClass)(env, c"java/io/IOException".as_ptr());
        if !class.is_null() {
            let message = std::ffi::CString::new(e.to_string().replace('\0', "?")).unwrap();
            (j.ThrowNew)(env, class, message.as_ptr());
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "system" fn Java_dev_peanuts_app_Nup_nxOpen(
    env: *mut JNIEnv,
    _: jclass,
    path: jstring,
) -> i64 {
    let result = guard(|| {
        if path.is_null() {
            return Err(invalid("null NX path"));
        }
        let s = unsafe {
            let j = &(**env).v1_1;
            let len = (j.GetStringLength)(env, path);
            let p = (j.GetStringChars)(env, path, std::ptr::null_mut());
            if p.is_null() {
                return Err(invalid("cannot read NX path"));
            }
            let text = String::from_utf16(std::slice::from_raw_parts(p, len as usize));
            (j.ReleaseStringChars)(env, path, p);
            text.map_err(invalid)?
        };
        open(Path::new(&s))
    });
    match result {
        Ok(view) => Arc::into_raw(view) as i64,
        Err(e) => {
            unsafe { throw(env, e) };
            0
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "system" fn Java_dev_peanuts_app_Nup_nxSize(
    _: *mut JNIEnv,
    _: jclass,
    handle: i64,
) -> i64 {
    if handle == 0 {
        return 0;
    }
    unsafe { (*(handle as *const View)).len as i64 }
}
#[unsafe(no_mangle)]
unsafe extern "system" fn Java_dev_peanuts_app_Nup_nxClose(_: *mut JNIEnv, _: jclass, handle: i64) {
    unsafe { pn_nx_close(handle as *const View) }
}
#[unsafe(no_mangle)]
unsafe extern "system" fn Java_dev_peanuts_app_Nup_nxRead(
    env: *mut JNIEnv,
    _: jclass,
    handle: i64,
    pos: i64,
    out: jbyteArray,
    off: i32,
    n: i32,
) {
    if let Err(e) = guard(|| {
        if handle == 0
            || out.is_null()
            || n < 0
            || pos < 0
            || off < 0
            || off
                .checked_add(n)
                .is_none_or(|end| end > unsafe { ((**env).v1_1.GetArrayLength)(env, out) })
        {
            return Err(invalid("invalid NX output range"));
        }
        let view = unsafe { &*(handle as *const View) };
        if (pos as u64 + n as u64) > view.len {
            return Err(invalid("past end of NX view"));
        }
        let mut bytes = vec![0; n.clamp(0, 1 << 20) as usize];
        let mut done = 0;
        while done < n {
            let k = bytes.len().min((n - done) as usize);
            view.copy(pos as u64 + done as u64, &mut bytes[..k])?;
            unsafe {
                ((**env).v1_1.SetByteArrayRegion)(
                    env,
                    out,
                    off + done,
                    k as i32,
                    bytes.as_ptr().cast(),
                );
                if ((**env).v1_2.ExceptionCheck)(env) {
                    break;
                }
            }
            done += k as i32;
        }
        Ok(())
    }) {
        unsafe { throw(env, e) }
    }
}
