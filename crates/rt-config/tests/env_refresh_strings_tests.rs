// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The launcher sets the game's environment after the host started (`nxhost_env_changed` → `pn_rt_env_refresh`): a
//! string table read before that follows the new values, DM_TEMP's writable folder included.

use std::ffi::CStr;

use rt_config::{PnConfigStrId, pn_rt_config_str, pn_rt_env_refresh};

fn temp() -> Option<String> {
    let p = pn_rt_config_str(PnConfigStrId::Temp);
    // SAFETY: null or a NUL-terminated string that lives as long as the process.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

#[test]
fn an_early_read_table_follows_the_launchers_environment() {
    let base = std::env::temp_dir().join(format!("pn-env-refresh-{}", std::process::id()));
    let early = base.join("early");
    std::fs::create_dir_all(&early).unwrap();
    // SAFETY: this test binary has one test, so no other thread reads the environment meanwhile.
    unsafe { std::env::set_var("DM_TEMP", &early) };
    pn_rt_env_refresh();
    assert_eq!(temp().as_deref(), early.to_str(), "an early reader");
    // The launcher's folder takes no file (a folder sits at the probe's name): the refresh resolves it again.
    let game = base.join("0100000000010000");
    std::fs::create_dir_all(game.join(format!(".pn-write-probe-{}", std::process::id()))).unwrap();
    let cache = base.join("cache");
    unsafe {
        std::env::set_var("DM_TEMP", &game);
        std::env::set_var("TMPDIR", &cache);
    }
    pn_rt_env_refresh();
    let got = temp().unwrap();
    assert_eq!(
        std::path::Path::new(&got),
        cache.join("pn-temp").join("0100000000010000")
    );
    let _ = std::fs::remove_dir_all(&base);
}
