// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The control data's icon (JPEG) as a PNG file, with stb_image and stb_image_write (third_party/stb; build.rs).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;

use crate::nx::{Result, nx_err};

unsafe extern "C" {
    fn stbi_load_from_memory(
        b: *const u8,
        n: c_int,
        w: *mut c_int,
        h: *mut c_int,
        channels: *mut c_int,
        want: c_int,
    ) -> *mut u8;
    fn stbi_failure_reason() -> *const c_char;
    fn stbi_image_free(p: *mut c_void);
    fn stbi_write_png(
        path: *const c_char,
        w: c_int,
        h: c_int,
        channels: c_int,
        px: *const c_void,
        stride: c_int,
    ) -> c_int;
}

/// stb's pixels, three bytes each
struct Pixels(*mut u8);

impl Drop for Pixels {
    fn drop(&mut self) {
        // SAFETY: stb's own allocation, freed once
        unsafe { stbi_image_free(self.0.cast()) }
    }
}

pub fn jpeg_to_png(jpg: &[u8], png: &Path) -> Result<()> {
    let cannot = || nx_err!("icon: cannot write {}", png.display());
    let path = CString::new(png.to_string_lossy().as_bytes()).map_err(|_| cannot())?;
    let (mut w, mut h, mut n) = (0, 0, 0);
    // SAFETY: the slice with its length (an icon is at most 4 MiB), and places for the answers
    let px = Pixels(unsafe {
        stbi_load_from_memory(jpg.as_ptr(), jpg.len() as c_int, &mut w, &mut h, &mut n, 3)
    });
    if px.0.is_null() {
        // SAFETY: a static C string, set by the call that failed
        let why = unsafe { CStr::from_ptr(stbi_failure_reason()) }.to_string_lossy();
        return Err(nx_err!("icon: not a JPEG the decoder reads ({why})"));
    }
    // SAFETY: w x h pixels of three bytes, which stb has checked to fit an int, and a C string
    if unsafe { stbi_write_png(path.as_ptr(), w, h, 3, px.0.cast(), w * 3) } == 0 {
        return Err(cannot());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey JPEG of 8 x 8: one block with a DC value of 0
    fn jpeg() -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xDB, 0, 67, 0];
        j.extend([1; 64]);
        j.extend([0xFF, 0xC0, 0, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
        for class in [0x00, 0x10] {
            j.extend([0xFF, 0xC4, 0, 20, class, 1]);
            j.extend([0; 16]); // one code of one bit, for the value 0
        }
        j.extend([0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 63, 0, 0x3F, 0xFF, 0xD9]);
        j
    }

    #[test]
    fn a_jpeg_becomes_a_png() {
        let dir = std::env::temp_dir().join(format!("icon_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("icon.png");
        jpeg_to_png(&jpeg(), &png).unwrap();
        let b = std::fs::read(&png).unwrap();
        assert_eq!(b[..8], *b"\x89PNG\r\n\x1a\n");
        assert_eq!(b[16..24], [0, 0, 0, 8, 0, 0, 0, 8]);

        let e = jpeg_to_png(b"no picture", &png).unwrap_err();
        assert!(
            e.0.starts_with("icon: not a JPEG the decoder reads ("),
            "{e}"
        );
        let e = jpeg_to_png(&jpeg(), &dir.join("none/icon.png")).unwrap_err();
        assert!(e.0.starts_with("icon: cannot write "), "{e}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
