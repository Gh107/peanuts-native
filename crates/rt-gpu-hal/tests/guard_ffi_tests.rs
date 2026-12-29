// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The guard through its C ABI, with a real file: one test, since the guard is process-wide.

use rt_gpu_hal::guard::{
    PN_GUARD_PREWARM as PW, pn_guard_enter, pn_guard_hold, pn_guard_leave, pn_guard_line,
    pn_guard_open, pn_guard_prewarm_threads,
};
use std::ffi::{CStr, CString};

fn line() -> String {
    // SAFETY: pn_guard_line is NUL-terminated and valid until this thread's next guard call.
    unsafe { CStr::from_ptr(pn_guard_line()) }
        .to_string_lossy()
        .into_owned()
}

fn open(dir: &CString) -> Option<String> {
    // SAFETY: NUL-terminated strings or null.
    let r = unsafe {
        pn_guard_open(
            dir.as_ptr(),
            std::ptr::null(),
            0x13b5,
            0x1234,
            0x0a00_0000,
            std::ptr::null(),
            true,
        )
    };
    r.then(line)
}

fn leave() -> bool {
    pn_guard_leave(PW)
}

#[test]
fn deaths_holds_and_clean_runs_through_the_c_abi() {
    let d = std::env::temp_dir().join(format!("pn-guard-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let file = d.join("adapt-13b5-1234-0a000000.txt");

    // SAFETY: null strings are allowed.
    assert!(!unsafe {
        pn_guard_open(
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            0,
            std::ptr::null(),
            true,
        )
    });
    assert_eq!(open(&dir), None, "a first start: no history");
    assert_eq!(pn_guard_prewarm_threads(4), 4);
    pn_guard_enter(PW);
    assert!(
        std::fs::read_to_string(&file).unwrap().contains("open 0"),
        "the mark is in the file"
    );

    // the app goes to the background: the mark is lifted; the system ending it there is no death
    pn_guard_hold(true);
    assert!(!std::fs::read_to_string(&file).unwrap().contains("open"));
    assert_eq!(open(&dir), None, "a kill in the background is no death");

    // entering while in the background keeps the mark lifted; back in front it is set
    pn_guard_enter(PW);
    assert!(!std::fs::read_to_string(&file).unwrap().contains("open"));
    pn_guard_hold(false);
    assert!(std::fs::read_to_string(&file).unwrap().contains("open 0"));

    // a death in front: one thread next start
    let line = open(&dir).expect("a death is reported");
    assert!(line.contains("with one thread"), "{line}");
    assert_eq!(pn_guard_prewarm_threads(4), 1);

    // a prewarm that ends while the app is in the background is a clean run
    pn_guard_enter(PW);
    pn_guard_hold(true);
    assert!(!leave(), "one clean run: no rise yet");
    pn_guard_hold(false);
    assert!(
        !std::fs::read_to_string(&file).unwrap().contains("open"),
        "no mark after the leave"
    );
    assert!(std::fs::read_to_string(&file).unwrap().contains("clean=1"));
    let prior = std::fs::read(&file).unwrap();
    for enabled in [false, true] {
        // Disabled with a directory, then enabled without a usable directory.
        let null = std::ptr::null();
        let temp = if enabled { null } else { dir.as_ptr() };
        // SAFETY: all strings are null or NUL-terminated.
        assert!(!unsafe { pn_guard_open(temp, null, 1, 2, 3, null, enabled) });
        assert_eq!(pn_guard_prewarm_threads(4), 4);
        pn_guard_enter(PW);
        assert_eq!(std::fs::read(&file).unwrap(), prior);
        assert_eq!(open(&dir), None);
        assert_eq!(pn_guard_prewarm_threads(4), 1);
    }
    std::fs::write(&file, [255]).unwrap();
    open(&dir);
    assert_eq!(std::fs::read(file.with_extension("bad")).unwrap(), [255]);
    assert!(file.exists());
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    open(&dir);
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, "preserve").unwrap();
    pn_guard_enter(PW);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "preserve");
    let _ = std::fs::remove_dir_all(&d);
}
