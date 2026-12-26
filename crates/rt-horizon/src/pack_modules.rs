// SPDX-License-Identifier: GPL-3.0-only
//! The modules an Android pack was made with: the `modules` row of `<pack>/pack.tsv`, which names the modules the packer rewrote,
//! separated by spaces.
//!
//! A game whose registered builds have different module sets (Mario Kart World: 1.8.0 has a subsdk1 that 1.0.0 lacks) lists every
//! module in its profile, and a dump packs those of its own build.

use std::ffi::{CStr, c_char};
use std::path::Path;

/// The modules `text`, a `pack.tsv`, names. None without a `modules` row (the first one counts), with one that names more than
/// `max`, and with a name that is not a plain module name (it has a `/`, or starts with a `.`). At most `room` bytes of names.
fn modules(text: &[u8], room: usize, max: usize) -> Option<Vec<&[u8]>> {
    let row = text
        .split(|&c| c == b'\n')
        .find_map(|line| line.strip_prefix(b"modules\t"))?;
    let row = row
        .split(|&c| c == b'\r' || c == 0)
        .next()
        .filter(|row| row.len() < room)?;
    let names: Vec<_> = row
        .split(|&c| c == b' ')
        .filter(|n| !n.is_empty())
        .collect();
    let plain = |name: &&[u8]| !name.contains(&b'/') && !name.starts_with(b".");
    (names.len() <= max && names.iter().all(plain)).then_some(names)
}

/// `pack.tsv` in the folder `dir`.
fn pack_tsv(dir: &CStr) -> Option<Vec<u8>> {
    #[cfg(unix)]
    let dir = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(dir.to_bytes())
    };
    #[cfg(not(unix))]
    let dir = dir.to_str().ok()?;
    std::fs::read(Path::new(dir).join("pack.tsv")).ok()
}

/// Fills `names` (at most `max` pointers into `buf`) from `<dir>/pack.tsv` and returns how many. 0 when the row cannot be
/// trusted, or is not there: the caller then takes the profile's list.
///
/// # Safety
///
/// `dir` must be a C string, `buf` valid for writes of `len` bytes and `names` for writes of `max` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pack_modules(
    dir: *const c_char,
    buf: *mut c_char,
    len: usize,
    names: *mut *const c_char,
    max: i32,
) -> i32 {
    // SAFETY: the caller's contract above.
    let Some(text) = pack_tsv(unsafe { CStr::from_ptr(dir) }) else {
        return 0;
    };
    let max = usize::try_from(max).unwrap_or(0);
    let Some(found) = modules(&text, len, max) else {
        return 0;
    };
    let mut at = buf;
    for (i, name) in found.iter().enumerate() {
        // SAFETY: at most `max` names; with a NUL each they take no more than the row and its end, which `modules` holds to `len`.
        unsafe {
            at.copy_from_nonoverlapping(name.as_ptr().cast(), name.len());
            at.add(name.len()).write(0);
            names.add(i).write(at);
            at = at.add(name.len() + 1);
        }
    }
    found.len() as i32 // at most `max`
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Option<Vec<&str>> {
        let names = modules(text.as_bytes(), 512, 4)?;
        Some(names.iter().map(|n| str::from_utf8(n).unwrap()).collect())
    }

    #[test]
    fn the_row_names_the_modules() {
        let pack = "format\t1\nversion\tv0\nmodules\tmain subsdk0 sdk\nbuild\tmain=aa\n";
        assert_eq!(of(pack), Some(vec!["main", "subsdk0", "sdk"]));
        assert_eq!(
            of("modules\tmain  sdk \r\n"),
            Some(vec!["main", "sdk"]),
            "CRLF, spaces"
        );
        assert_eq!(of("modules\tmain"), Some(vec!["main"]), "no line end");
        assert_eq!(
            of("modules\tmain\nmodules\tsdk\n"),
            Some(vec!["main"]),
            "the first row"
        );
    }

    #[test]
    fn no_row_is_the_profiles_list() {
        for text in [
            "",
            "format\t1\nversion\tv0\n",
            "modules main\n",
            " modules\tmain\n",
            "modules\t\n",
            "modules\t  \r\n",
        ] {
            assert_eq!(of(text).unwrap_or_default(), [""; 0], "{text:?}");
        }
    }

    #[test]
    fn a_row_that_is_not_trusted() {
        assert_eq!(of("modules\ta b c d\n").map(|n| n.len()), Some(4));
        assert_eq!(
            of("modules\ta b c d e\n"),
            None,
            "more than the profile has"
        );
        assert_eq!(of("modules\tmain ../evil sdk\n"), None);
        assert_eq!(of("modules\tmain .hidden\n"), None);
        assert_eq!(
            of("modules\tmain a/b\nmodules\tmain\n"),
            None,
            "no second row instead"
        );
        let long = format!("modules\t{}\n", "a".repeat(512));
        assert_eq!(of(&long), None, "the names and their end do not fit");
        assert!(of(&long.replacen('a', "", 1)).is_some());
    }

    #[test]
    fn a_long_line_is_one_line() {
        // The old C read 1,023 bytes at a time: here it would have taken what follows them for the row.
        let title = format!("title\t{}", "x".repeat(1017));
        let pack = format!("{title}modules\tevil\nmodules\tmain\n");
        assert_eq!((title.len(), of(&pack)), (1023, Some(vec!["main"])));
    }

    #[test]
    fn c_strings_in_the_callers_buffer() {
        let dir = std::env::temp_dir().join(format!("pn_pack_modules_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = std::ffi::CString::new(dir.to_str().unwrap()).unwrap();
        let ask = |len: usize, max: i32| {
            let (mut buf, mut names) = ([1 as c_char; 16], [std::ptr::null(); 4]);
            let n = unsafe {
                pn_hz_pack_modules(
                    path.as_ptr(),
                    buf.as_mut_ptr(),
                    len,
                    names.as_mut_ptr(),
                    max,
                )
            };
            assert!(buf[len..].iter().all(|&c| c == 1), "past the buffer");
            names[..n as usize]
                .iter()
                .map(|&n| unsafe { CStr::from_ptr(n) }.to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(ask(16, 4), [""; 0], "no pack.tsv");
        std::fs::write(dir.join("pack.tsv"), "modules\tmain sdk\n").unwrap();
        assert_eq!(ask(9, 4), ["main", "sdk"]);
        assert_eq!(ask(8, 4), [""; 0], "one byte short");
        assert_eq!(ask(0, 4), [""; 0]);
        assert_eq!(ask(16, 1), [""; 0]);
        assert_eq!(ask(16, -1), [""; 0]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
