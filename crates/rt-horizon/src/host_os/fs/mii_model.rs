// SPDX-License-Identifier: GPL-3.0-only
//! The stand-in for the MiiModel system data, for a player without the firmware's (`content.rs`), ported from engine/host/hle_mii.c.

use crate::mii::{
    PN_MII_SHAPE_FILE, PN_MII_TEXTURE_FILE, pn_hz_mii_shape_file, pn_hz_mii_texture_file,
};
use rt_config::log::log;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::sync::OnceLock;

fn mii_write(dir: &Path, name: &str, data: &[u8]) -> bool {
    let path = dir.join(name);
    if let Err(e) = std::fs::write(&path, data) {
        log(format_args!(
            "[RED] mii: cannot write the MiiModel stand-in {}: {e}",
            path.display()
        ));
        return false;
    }
    true
}

/// Written once in a run: the query and the mount share the first attempt, a failed one too.
pub fn stand_in(dir: &Path) -> bool {
    static DONE: OnceLock<bool> = OnceLock::new();
    *DONE.get_or_init(|| write_model(dir))
}

fn write_model(dir: &Path) -> bool {
    let _ = DirBuilder::new().recursive(true).mode(0o755).create(dir);
    let mut data = vec![0; PN_MII_SHAPE_FILE];
    // SAFETY: room for the larger of the two files.
    unsafe {
        pn_hz_mii_texture_file(data.as_mut_ptr());
    }
    let mut ok = true;
    for name in [
        "NXTextureLowLinear.dat",
        "NXTextureLowSRGB.dat",
        "NXTextureMidLinear.dat",
        "NXTextureMidSRGB.dat",
    ] {
        ok &= mii_write(dir, name, &data[..PN_MII_TEXTURE_FILE]);
    }
    // SAFETY: as above.
    unsafe {
        pn_hz_mii_shape_file(data.as_mut_ptr());
    }
    for name in ["ShapeMid.dat", "ShapeHigh.dat"] {
        ok &= mii_write(dir, name, &data);
    }
    log(format_args!(
        "mii: MiiModel system data is the host's stand-in (no textures, every shape one degenerate triangle: Mii heads draw nothing) in {}",
        dir.display()
    ));
    ok
}

#[cfg(test)]
#[test]
fn model_files() {
    let dir = std::env::temp_dir().join(format!("pn-mii-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert!(stand_in(&dir));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 6);
    for (name, size) in [
        ("ShapeHigh.dat", PN_MII_SHAPE_FILE),
        ("NXTextureMidLinear.dat", PN_MII_TEXTURE_FILE),
    ] {
        assert_eq!(std::fs::read(dir.join(name)).unwrap().len(), size);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
