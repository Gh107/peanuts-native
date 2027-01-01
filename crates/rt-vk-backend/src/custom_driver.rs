// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_driver.c.
//! Which custom GPU driver `DM_VK_DRIVER` names: its folder and library, the library a driver zip's `meta.json` names,
//! and the name the driver goes by in the pipeline cache's file. The loader opens it once per process.

#[cfg(all(unix, any(target_os = "android", feature = "c-driver")))]
mod loader;

use core::ffi::{CStr, c_char};
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

static QUERY_WAIT_SKIP: AtomicBool = AtomicBool::new(false);
static HOST_PTR_IMPORT: AtomicBool = AtomicBool::new(false);
static QUERY_RESULT_STRIDE: AtomicU32 = AtomicU32::new(4);

/// Maximum stride accepted from a driver's `meta.json` `queryResultStride` field.
const MAX_QUERY_RESULT_STRIDE: u32 = 256;

/// A custom driver was asked for and opened, but the system's runs in its place, as the library does not load. What was set for the custom one
/// (its abilities, `TU_OQ_WFI`) does not hold then. Known once there is a Vulkan instance.
pub fn fell_back() -> bool {
    #[cfg(all(unix, any(target_os = "android", feature = "c-driver")))]
    return loader::fell_back();
    #[cfg(not(all(unix, any(target_os = "android", feature = "c-driver"))))]
    false
}

/// Whether the loaded custom driver's `meta.json` advertised `"supportsQueryWaitSkip": true`.
pub fn query_wait_skip() -> bool {
    QUERY_WAIT_SKIP.load(Relaxed) && !fell_back()
}

/// Whether the loaded custom driver's `meta.json` advertised `"supportsHostPtrImport": true`.
pub fn host_ptr_import() -> bool {
    HOST_PTR_IMPORT.load(Relaxed) && !fell_back()
}

/// Returns the loaded custom driver's occlusion query result stride in bytes (`4` by default, or
/// e.g. `48` when `meta.json` advertises `"queryResultStride": 48` alongside
/// `"supportsQueryWaitSkip": true`).
pub fn query_result_stride() -> u32 {
    if !query_wait_skip() {
        return 4;
    }
    let s = QUERY_RESULT_STRIDE.load(Relaxed);
    if s >= 4 && s % 4 == 0 && s <= MAX_QUERY_RESULT_STRIDE {
        s
    } else {
        4
    }
}

/// Minimal RFC 8259 cursor used to read top-level `"queryResultStride"` without adding a
/// `serde_json` dependency edge to `rt-vk-backend` (`Cargo.lock` stays unchanged).
#[cfg(any(test, all(unix, any(target_os = "android", feature = "c-driver"))))]
struct JsonCursor<'a> {
    b: &'a [u8],
    i: usize,
}

#[cfg(any(test, all(unix, any(target_os = "android", feature = "c-driver"))))]
impl<'a> JsonCursor<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn parse_string(&mut self) -> Option<(&'a [u8], bool)> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.i += 1;
        let start = self.i;
        let mut escaped = false;
        while self.i < self.b.len() {
            let ch = self.b[self.i];
            if ch < 0x20 {
                return None;
            }
            if ch == b'"' {
                let raw = &self.b[start..self.i];
                self.i += 1;
                return Some((raw, escaped));
            }
            if ch == b'\\' {
                escaped = true;
                self.i += 1;
                let esc = *self.b.get(self.i)?;
                self.i += 1;
                match esc {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                    b'u' => {
                        let end = self.i.checked_add(4)?;
                        if end > self.b.len()
                            || !self.b[self.i..end].iter().all(u8::is_ascii_hexdigit)
                        {
                            return None;
                        }
                        self.i = end;
                    }
                    _ => return None,
                }
                continue;
            }
            self.i += 1;
        }
        None
    }

    fn skip_number(&mut self) -> Option<Option<u32>> {
        let start = self.i;
        let neg = if self.peek() == Some(b'-') {
            self.i += 1;
            true
        } else {
            false
        };
        let first = *self.b.get(self.i)?;
        if first == b'0' {
            self.i += 1;
        } else if first.is_ascii_digit() {
            self.i += 1;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
        } else {
            return None;
        }
        let int_end = self.i;
        let mut pure_int = !neg;
        if self.peek() == Some(b'.') {
            pure_int = false;
            self.i += 1;
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return None;
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            pure_int = false;
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return None;
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if !pure_int {
            return Some(None);
        }
        let mut val = 0u32;
        for &d in &self.b[start..int_end] {
            val = val.checked_mul(10)?.checked_add(u32::from(d - b'0'))?;
        }
        Some(Some(val))
    }

    fn skip_value(&mut self, depth: usize) -> Option<Option<u32>> {
        if depth > 32 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'"' => {
                self.parse_string()?;
                Some(None)
            }
            b'{' => {
                self.i += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.i += 1;
                    return Some(None);
                }
                loop {
                    self.skip_ws();
                    self.parse_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return None;
                    }
                    self.i += 1;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            return Some(None);
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return Some(None);
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Some(None);
                        }
                        _ => return None,
                    }
                }
            }
            b't' => self
                .b
                .get(self.i..self.i + 4)
                .filter(|s| *s == b"true")
                .map(|_| {
                    self.i += 4;
                    None
                }),
            b'f' => self
                .b
                .get(self.i..self.i + 5)
                .filter(|s| *s == b"false")
                .map(|_| {
                    self.i += 5;
                    None
                }),
            b'n' => self
                .b
                .get(self.i..self.i + 4)
                .filter(|s| *s == b"null")
                .map(|_| {
                    self.i += 4;
                    None
                }),
            b'-' | b'0'..=b'9' => self.skip_number(),
            _ => None,
        }
    }
}

/// Parses an optional top-level `"queryResultStride": <u32>` field from a driver's `meta.json`.
/// Rejects nested objects, string values, unrelated fields mentioning the key, malformed JSON,
/// and invalid/zero/unaligned/oversized strides (all safely fall back to `4`).
#[cfg(any(test, all(unix, any(target_os = "android", feature = "c-driver"))))]
pub(crate) fn parse_query_result_stride(meta: &[u8]) -> u32 {
    let meta = meta.split(|b| *b == 0).next().unwrap_or(&[]);
    let mut c = JsonCursor { b: meta, i: 0 };
    c.skip_ws();
    if c.peek() != Some(b'{') {
        return 4;
    }
    c.i += 1;
    c.skip_ws();
    let mut found = 4u32;
    if c.peek() == Some(b'}') {
        return 4;
    }
    loop {
        c.skip_ws();
        let Some((key, escaped)) = c.parse_string() else {
            return 4;
        };
        c.skip_ws();
        if c.peek() != Some(b':') {
            return 4;
        }
        c.i += 1;
        let Some(int_val) = c.skip_value(1) else {
            return 4;
        };
        if !escaped && key == b"queryResultStride" {
            found = match int_val {
                Some(v) if (4..=MAX_QUERY_RESULT_STRIDE).contains(&v) && v % 4 == 0 => v,
                _ => 4,
            };
        }
        c.skip_ws();
        match c.peek() {
            Some(b',') => c.i += 1,
            Some(b'}') => {
                c.i += 1;
                break;
            }
            _ => return 4,
        }
    }
    c.skip_ws();
    if c.i == c.b.len() { found } else { 4 }
}

/// What `DM_VK_DRIVER` names.
///
/// cbindgen:prefix-with-name
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PnVkbDriverKind {
    /// The system's driver.
    System,
    /// A library with its path.
    Library,
    /// A folder, whose `meta.json` names the library.
    Folder,
    /// A library without its path, or with too long a one.
    NoPath,
}

/// Where a custom driver is.
#[repr(C)]
pub struct PnVkbDriver {
    /// Its folder, with the slash at the end.
    pub dir: [c_char; 1024],
    /// The library's file name.
    pub name: [c_char; 256],
    /// It is on shared storage, which is mounted without the right to load a library.
    pub shared: bool,
    /// It is Turnip, Mesa's Adreno driver.
    pub turnip: bool,
    /// `meta.json` advertised `"supportsQueryWaitSkip": true` (`TU_OQ_WFI=2`).
    pub supports_query_wait_skip: bool,
    /// `meta.json` advertised `"supportsHostPtrImport": true` (`VK_EXT_external_memory_host`).
    pub supports_host_ptr_import: bool,
}

/// Writes as much of the parts as fits before a 0 at the end.
fn put(out: &mut [c_char], parts: &[&[u8]]) {
    let room = out.len().saturating_sub(1);
    let mut n = 0;
    for b in parts.iter().flat_map(|p| p.iter()).take(room) {
        out[n] = *b as c_char;
        n += 1;
    }
    if let Some(end) = out.get_mut(n) {
        *end = 0;
    }
}

fn text(field: &[c_char]) -> &[u8] {
    // SAFETY: the same bytes; c_char and u8 have one size.
    let bytes = unsafe { slice::from_raw_parts(field.as_ptr().cast::<u8>(), field.len()) };
    bytes.split(|b| *b == 0).next().unwrap_or(&[])
}

impl Default for PnVkbDriver {
    fn default() -> Self {
        PnVkbDriver {
            dir: [0; 1024],
            name: [0; 256],
            shared: false,
            turnip: false,
            supports_query_wait_skip: false,
            supports_host_ptr_import: false,
        }
    }
}

impl PnVkbDriver {
    fn set_dir(&mut self, parts: &[&[u8]]) {
        put(&mut self.dir, parts);
        let dir = text(&self.dir);
        self.shared = dir.starts_with(b"/sdcard/") || dir.starts_with(b"/storage/");
    }

    fn set_name(&mut self, name: &[u8]) {
        put(&mut self.name, &[name]);
        self.turnip = rt_gpu_hal::turnip_hints::is_turnip(name);
    }
}

/// Takes `DM_VK_DRIVER` apart. `driver` has the folder afterwards, and for a library its name.
///
/// # Safety
/// `value` must be null or a NUL-terminated string, and `driver` a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_driver_place(
    value: *const c_char,
    driver: *mut PnVkbDriver,
) -> PnVkbDriverKind {
    if value.is_null() {
        return PnVkbDriverKind::System;
    }
    // SAFETY: a string and a driver per contract.
    let (value, driver) = unsafe { (CStr::from_ptr(value).to_bytes(), &mut *driver) };
    if value.is_empty() || value == b"system" {
        return PnVkbDriverKind::System;
    }
    if value.len() > 3 && value.ends_with(b".so") {
        let Some(slash) = value.iter().rposition(|b| *b == b'/') else {
            return PnVkbDriverKind::NoPath;
        };
        let (dir, name) = value.split_at(slash + 1);
        if dir.len() >= driver.dir.len() || name.len() >= driver.name.len() {
            return PnVkbDriverKind::NoPath;
        }
        driver.set_dir(&[dir]);
        driver.set_name(name);
        return PnVkbDriverKind::Library;
    }
    let slash: &[u8] = if value.ends_with(b"/") { b"" } else { b"/" };
    driver.set_dir(&[value, slash]);
    PnVkbDriverKind::Folder
}

/// `"libraryName"` of a `meta.json`: the one string the loader needs of a small file, so no parser of JSON.
fn library_name(meta: &[u8]) -> Option<&[u8]> {
    const KEY: &[u8] = b"\"libraryName\"";
    let meta = meta.split(|b| *b == 0).next()?;
    let after = &meta[meta.windows(KEY.len()).position(|w| w == KEY)? + KEY.len()..];
    let value = &after[after.iter().position(|b| *b == b':')?..];
    let mut quoted = value.split(|b| *b == b'"').skip(1);
    let name = quoted.next()?;
    quoted.next()?; // the closing quote is there
    Some(name)
}

/// Reads a JSON boolean property matching `key` (`true` -> `true`, else `false`).
fn bool_field(meta: &[u8], key: &[u8]) -> bool {
    let meta = meta.split(|b| *b == 0).next().unwrap_or(&[]);
    let Some(pos) = meta.windows(key.len()).position(|w| w == key) else {
        return false;
    };
    let after = &meta[pos + key.len()..];
    let Some(colon) = after.iter().position(|b| *b == b':') else {
        return false;
    };
    let value = after[colon + 1..]
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace());
    let mut head = [0u8; 5];
    let mut n = 0usize;
    for b in value {
        if n == head.len() {
            break;
        }
        head[n] = b;
        n += 1;
    }
    if n < 4 || &head[..4] != b"true" {
        return false;
    }
    n == 4 || !(head[4].is_ascii_alphanumeric() || head[4] == b'_')
}

/// Takes the library's name from the text of the folder's `meta.json`; false when it has none, or one that is not a file name.
///
/// # Safety
/// `meta` must be readable for `len` bytes and `driver` a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_driver_library(
    meta: *const c_char,
    len: usize,
    driver: *mut PnVkbDriver,
) -> bool {
    // SAFETY: the bytes and a driver per contract.
    let (meta, driver) = unsafe { (slice::from_raw_parts(meta.cast::<u8>(), len), &mut *driver) };
    let qws = bool_field(meta, b"\"supportsQueryWaitSkip\"");
    let hpi = bool_field(meta, b"\"supportsHostPtrImport\"");
    driver.supports_query_wait_skip = qws;
    driver.supports_host_ptr_import = hpi;
    match library_name(meta) {
        Some(name)
            if !name.is_empty() && name.len() < driver.name.len() && !name.contains(&b'/') =>
        {
            driver.set_name(name);
            true
        }
        _ => false,
    }
}

/// What the driver is called in a file's name, in `out` (`cap` bytes): its folder's name, else the library's, with a `_` for all but
/// letters, digits, `-`, `_` and `.`. The launcher makes the same name (`Readiness.java`).
///
/// # Safety
/// `driver` must point to a driver and `out` be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_driver_tag(
    driver: *const PnVkbDriver,
    out: *mut c_char,
    cap: usize,
) {
    // SAFETY: a driver per contract.
    let driver = unsafe { &*driver };
    let dir = text(&driver.dir);
    let folder = dir[..dir.len().saturating_sub(1)]
        .rsplit(|b| *b == b'/')
        .next()
        .unwrap_or(&[]);
    let name = if folder.is_empty() {
        text(&driver.name)
    } else {
        folder
    };
    let safe = |b: &u8| {
        if b.is_ascii_alphanumeric() || b"-_.".contains(b) {
            *b
        } else {
            b'_'
        }
    };
    let name: Vec<u8> = name.iter().map(safe).collect();
    if cap != 0 {
        // SAFETY: `cap` bytes per contract.
        put(unsafe { slice::from_raw_parts_mut(out, cap) }, &[&name]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(value: &str) -> (PnVkbDriverKind, PnVkbDriver) {
        let (value, mut d) = (
            std::ffi::CString::new(value).unwrap(),
            PnVkbDriver::default(),
        );
        // SAFETY: a string and a driver.
        (unsafe { pn_vkb_driver_place(value.as_ptr(), &mut d) }, d)
    }

    fn library(meta: &[u8]) -> Option<String> {
        let mut d = PnVkbDriver::default();
        // SAFETY: the bytes and a driver.
        unsafe { pn_vkb_driver_library(meta.as_ptr().cast(), meta.len(), &mut d) }
            .then(|| String::from_utf8(text(&d.name).to_vec()).unwrap())
    }

    fn tag(d: &PnVkbDriver) -> String {
        let mut out = [1; 96];
        // SAFETY: a driver and 96 bytes.
        unsafe { pn_vkb_driver_tag(d, out.as_mut_ptr(), out.len()) };
        String::from_utf8(text(&out).to_vec()).unwrap()
    }

    #[test]
    fn a_library_and_a_folder_are_told_apart() {
        let (kind, d) = place("/data/drv/turnip-26/vulkan.ad07xx.so");
        assert_eq!(
            (kind, text(&d.dir), text(&d.name)),
            (
                PnVkbDriverKind::Library,
                &b"/data/drv/turnip-26/"[..],
                &b"vulkan.ad07xx.so"[..]
            )
        );
        assert!(d.turnip && !d.shared);
        for folder in ["/data/drv/a", "/data/drv/a/"] {
            let (kind, d) = place(folder);
            assert_eq!(
                (kind, text(&d.dir)),
                (PnVkbDriverKind::Folder, &b"/data/drv/a/"[..])
            );
        }
        assert_eq!(place(".so").0, PnVkbDriverKind::Folder);
    }

    #[test]
    fn the_systems_driver_is_no_custom_one() {
        assert_eq!(
            [place("").0, place("system").0],
            [PnVkbDriverKind::System; 2]
        );
        // SAFETY: null is allowed.
        assert_eq!(
            unsafe { pn_vkb_driver_place(core::ptr::null(), &mut PnVkbDriver::default()) },
            PnVkbDriverKind::System
        );
    }

    #[test]
    fn a_library_needs_a_path_that_fits() {
        assert_eq!(place("vulkan.so").0, PnVkbDriverKind::NoPath);
        assert_eq!(
            place(&format!("/{}.so", "n".repeat(252))).0,
            PnVkbDriverKind::Library
        );
        assert_eq!(
            place(&format!("/{}.so", "n".repeat(253))).0,
            PnVkbDriverKind::NoPath
        );
        assert_eq!(
            place(&format!("/{}/a.so", "d".repeat(1021))).0,
            PnVkbDriverKind::Library
        );
        assert_eq!(
            place(&format!("/{}/a.so", "d".repeat(1022))).0,
            PnVkbDriverKind::NoPath
        );
    }

    #[test]
    fn shared_storage_is_noticed() {
        assert!(place("/sdcard/drv").1.shared && place("/storage/emulated/0/a.so").1.shared);
        assert!(!place("/data/sdcard/drv").1.shared);
    }

    #[test]
    fn the_library_is_the_one_meta_json_names() {
        let meta = br#"{"schemaVersion": 1, "name": "Turnip", "libraryName" : "vulkan.ad07xx.so", "minApi": 27}"#;
        assert_eq!(library(meta).as_deref(), Some("vulkan.ad07xx.so"));
        for bad in [
            &b""[..],
            b"{}",
            br#"{"libraryName"}"#,
            br#"{"libraryName": ""}"#,
            br#"{"libraryName": "a"#,
            br#"{"libraryName": "../a.so"}"#,
        ] {
            assert_eq!(library(bad), None);
        }
        assert_eq!(
            library(format!(r#"{{"libraryName": "{}"}}"#, "n".repeat(256)).as_bytes()),
            None
        );
    }

    #[test]
    fn the_name_is_the_folders_and_safe_in_a_file() {
        assert_eq!(
            tag(&place("/data/drv/Turnip 26.3 (a7xx)/x.so").1),
            "Turnip_26.3__a7xx_"
        );
        assert_eq!(tag(&place("/lib_x-1.so").1), "lib_x-1.so");
        assert_eq!(
            tag(&place(&format!("/data/{}", "a".repeat(120))).1),
            "a".repeat(95)
        );
    }

    #[test]
    fn meta_json_parses_turnip_capability_flags() {
        let meta = br#"{"schemaVersion": 1, "libraryName": "libvulkan_freedreno.so", "supportsQueryWaitSkip": true, "supportsHostPtrImport" : true}"#;
        let mut d = PnVkbDriver::default();
        // SAFETY: valid bytes and driver struct.
        assert!(unsafe { pn_vkb_driver_library(meta.as_ptr().cast(), meta.len(), &mut d) });
        assert!(d.turnip);
        assert!(d.supports_query_wait_skip);
        assert!(d.supports_host_ptr_import);
        // Parsing a candidate does not give its features to the system fallback.
        assert!(!query_wait_skip());
        assert!(!host_ptr_import());

        let false_meta = br#"{"libraryName": "vulkan.ad07xx.so", "supportsQueryWaitSkip": false, "supportsHostPtrImport": trueish}"#;
        let mut d2 = PnVkbDriver::default();
        // SAFETY: valid bytes and driver struct.
        assert!(unsafe {
            pn_vkb_driver_library(false_meta.as_ptr().cast(), false_meta.len(), &mut d2)
        });
        assert!(d2.turnip);
        assert!(!d2.supports_query_wait_skip);
        assert!(!d2.supports_host_ptr_import);
        assert!(!query_wait_skip());
        assert!(!host_ptr_import());
    }

    #[test]
    fn meta_json_parses_query_result_stride_safely() {
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 48}"#),
            48
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride" : 48, "name": "t"}"#),
            48
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 256}"#),
            256
        );
        assert_eq!(parse_query_result_stride(br#"{}"#), 4);
        assert_eq!(parse_query_result_stride(br#"{"queryResultStride": 0}"#), 4);
        assert_eq!(parse_query_result_stride(br#"{"queryResultStride": 5}"#), 4);
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 512}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": -48}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 48x}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": "48"}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 48.0}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 048}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"note": "\"queryResultStride\": 48", "ok": true}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"nested": {"queryResultStride": 48}}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"arr": [{"queryResultStride": 48}]}"#),
            4
        );
        assert_eq!(
            parse_query_result_stride(br#"{"note": "a\"b", "queryResultStride": 48}"#),
            48
        );
        assert_eq!(parse_query_result_stride(br#"{"queryResultStride": 48"#), 4);
        assert_eq!(
            parse_query_result_stride(br#"{"queryResultStride": 48} trailing"#),
            4
        );
    }
}
