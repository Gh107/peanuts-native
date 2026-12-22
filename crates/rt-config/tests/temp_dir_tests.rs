// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `temp_dir`: a DM_TEMP folder the process cannot write to gives way to the app cache.

use rt_config::temp_dir::resolve;

#[test]
fn a_temp_folder_that_takes_no_file_gives_way_to_tmpdir() {
    let base = std::env::temp_dir().join(format!("pn-cfg-tempdir-{}", std::process::id()));
    let ok = base.join("ok");
    std::fs::create_dir_all(&ok).unwrap();
    let ok_s = ok.to_str().unwrap();
    assert_eq!(resolve(ok_s, None), ok_s, "a writable folder stays");
    let missing = base.join("not-yet");
    assert_eq!(
        resolve(missing.to_str().unwrap(), None),
        missing.to_str().unwrap(),
        "a missing folder stays: its writers create it"
    );
    // A folder whose probe file name is taken by a folder: creating the probe fails as on a folder of another owner.
    let blocked = base.join("0100000000010000");
    std::fs::create_dir_all(blocked.join(format!(".pn-write-probe-{}", std::process::id())))
        .unwrap();
    let cache = base.join("cache");
    let got = resolve(blocked.to_str().unwrap(), Some(cache.to_str().unwrap()));
    assert_eq!(
        std::path::Path::new(&got),
        cache.join("pn-temp").join("0100000000010000")
    );
    assert!(std::path::Path::new(&got).is_dir());
    assert_eq!(
        resolve(blocked.to_str().unwrap(), Some(cache.to_str().unwrap())),
        got,
        "asked again: the same answer"
    );
    assert_eq!(
        resolve(blocked.to_str().unwrap(), None),
        blocked.to_str().unwrap(),
        "no TMPDIR: kept, with a red line"
    );
    let _ = std::fs::remove_dir_all(&base);
}
