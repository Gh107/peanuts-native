// SPDX-License-Identifier: GPL-3.0-only
//! Android database, editor and MiiModel mount, ported from engine/host/hle_mii.c.
use crate::mii::*;
use rt_config::log::log;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::fs::{DirBuilder, File};
use std::io::{BufReader, ErrorKind};
use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt};
use std::path::Path;
use std::sync::OnceLock;

const NOT_FOUND: u32 = 0x87e;
const TEST_MODE: u32 = 0x1987e;

fn mii_db_load() -> Vec<PnMiiInfo> {
    let Some(path) = rt_config::env_store::mii_db() else {
        return Vec::new();
    };
    let path = Path::new(OsStr::from_bytes(path.to_bytes()));
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                log(format_args!(
                    "[RED] mii: cannot open DM_MII_DB {}: {e}",
                    path.display()
                ));
            }
            return Vec::new();
        }
    };
    let records = database_records(BufReader::new(file)).unwrap_or_else(|| {
        log(format_args!(
            "[RED] mii: DM_MII_DB {} is not a Mii file",
            path.display()
        ));
        Vec::new()
    });
    log(format_args!(
        "mii: {} of the player's own Miis (DM_MII_DB)",
        records.len()
    ));
    records
}
fn mii_db() -> &'static [PnMiiInfo] {
    static DB: OnceLock<Vec<PnMiiInfo>> = OnceLock::new();
    DB.get_or_init(mii_db_load)
}

// Database never acquires a service pointer, so the SDK destructor has nothing to release.
type Object = *mut c_void;
extern "C" fn init(_: Object) -> u32 {
    log(format_args!(
        "mii: Database::Initialize (the six default Miis, none of the console's own)"
    ));
    0
}
extern "C" fn fin(_: Object) {}
extern "C" fn avail(_: Object) -> i32 {
    1
}
extern "C" fn updated(_: Object, _: i32) -> i32 {
    0
}
extern "C" fn full(_: Object) -> i32 {
    0
}
extern "C" fn format(_: Object) -> u32 {
    0
}
extern "C" fn count(_: Object, src: i32) -> i32 {
    pn_hz_mii_count(mii_db().len() as i32, src)
}

unsafe extern "C" fn get<const ELEMENTS: bool>(
    _: Object,
    out: *mut i32,
    buf: *mut u8,
    n: i32,
    src: i32,
) -> u32 {
    let db = mii_db();
    unsafe {
        *out = pn_hz_mii_get(db.as_ptr(), db.len() as i32, src, buf, n, ELEMENTS);
    }
    0
}
unsafe extern "C" fn index(_: Object, out: *mut i32, info: *const PnMiiInfo) -> u32 {
    let db = mii_db();
    let i = unsafe { pn_hz_mii_find(db.as_ptr(), db.len() as i32, info) };
    unsafe {
        *out = i;
    }
    if i < 0 { NOT_FOUND } else { 0 }
}
unsafe extern "C" fn latest(_: Object, info: *mut PnMiiInfo, src: i32) -> u32 {
    if src & 1 == 0 {
        return NOT_FOUND;
    }
    let db = mii_db();
    let i = unsafe { pn_hz_mii_find(db.as_ptr(), db.len() as i32, info) };
    if i < 0 {
        return NOT_FOUND;
    }
    unsafe {
        *info = db[i as usize];
    }
    0
}
#[cfg(target_os = "android")]
unsafe extern "C" fn random(_: Object, out: *mut PnMiiInfo, desc: *const i32) -> u32 {
    let gender = if desc.is_null() {
        0
    } else {
        unsafe { *desc.add(1) }
    };
    unsafe {
        pn_hz_mii_random(
            gender,
            super::entropy::dm_entropy64(),
            super::entropy::dm_entropy64(),
            out,
        );
    }
    0
}
unsafe extern "C" fn build_default(_: Object, out: *mut PnMiiInfo, i: i32) -> u32 {
    unsafe {
        pn_hz_mii_default(i, out);
    }
    0
}
extern "C" fn import_db(_: Object, _: *const c_void, n: usize) -> u32 {
    log(format_args!(
        "[RED] mii: Database::Import of {n} bytes refused (the host has no test mode)"
    ));
    TEST_MODE
}
extern "C" fn export(_: Object, _: *mut c_void, _: usize) -> u32 {
    log(format_args!("[RED] mii: Database::Export refused"));
    TEST_MODE
}
#[cfg(not(target_os = "android"))]
unsafe fn dm_applet_enter(_: *const c_char) {}
#[cfg(not(target_os = "android"))]
unsafe fn dm_applet_leave() {}

#[cfg(target_os = "android")]
unsafe extern "C" {
    fn dm_applet_enter(name: *const c_char);
    fn dm_applet_leave();
}
extern "C" fn append(_: *mut i32) -> u32 {
    unsafe {
        dm_applet_enter(c"Mii editor".as_ptr());
    }
    log(format_args!(
        "mii: AppendMii (the host has no Mii editor: cancelled)"
    ));
    unsafe {
        dm_applet_leave();
    }
    0xe7e
}
extern "C" fn edit() -> u32 {
    unsafe {
        dm_applet_enter(c"Mii editor".as_ptr());
    }
    log(format_args!(
        "mii: ShowMiiEdit (the host has no Mii editor)"
    ));
    unsafe {
        dm_applet_leave();
    }
    0
}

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

// The query and mount share the first attempt, including a failed write.
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_mii_standin(dir: *const c_char) -> i32 {
    static DONE: OnceLock<bool> = OnceLock::new();
    i32::from(*DONE.get_or_init(|| {
        let bytes = unsafe { CStr::from_ptr(dir) }.to_bytes();
        write_model(Path::new(OsStr::from_bytes(bytes)))
    }))
}

fn write_model(dir: &Path) -> bool {
    let _ = DirBuilder::new().recursive(true).mode(0o755).create(dir);
    let mut data = vec![0; PN_MII_SHAPE_FILE];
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

#[cfg(target_os = "android")]
mod entries {
    use super::super::ForceEntry;
    use super::*;

    // HLE_FORCE_BIG: preserve guest arguments and pass the destination in x16 before any Rust prologue.
    macro_rules! big {
        ($stub:ident, $target:path) => {
            core::arch::global_asm!(
                concat!(
                    ".text\n.p2align 2\n.globl pn_mii_", stringify!($stub),
                    "\n.hidden pn_mii_", stringify!($stub),
                    "\npn_mii_", stringify!($stub), ":\n",
                    "adrp x16, {target}\n",
                    "add x16, x16, :lo12:{target}\n",
                    "b dm_bigstack_enter"
                ),
                target = sym $target
            );
            unsafe extern "C" {
                #[link_name = concat!("pn_mii_", stringify!($stub))]
                fn $stub();
            }
        };
    }
    big!(init_bs, init);
    big!(count_bs, count);
    big!(get_bs, get::<false>);
    big!(get_elements_bs, get::<true>);
    big!(index_bs, index);
    big!(latest_bs, latest);
    big!(import_db_bs, import_db);
    big!(export_bs, export);
    big!(append_bs, append);
    big!(edit_bs, edit);

    #[unsafe(no_mangle)]
    #[unsafe(link_section = "swforce")]
    static pn_mii_force: [ForceEntry; 17] = [
    ForceEntry {
        name: c"_ZN2nn3mii8Database10InitializeEv".as_ptr(),
        function: init_bs as *const c_void,
        why: c"mii:u service; the host's database: the six default Miis, none of the console's own"
            .as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database8FinalizeEv".as_ptr(),
        function: fin as *const c_void,
        why: c"mii:u service; nothing to release".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database11IsAvailableEv".as_ptr(),
        function: avail as *const c_void,
        why: c"mii:u service; always available".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database9IsUpdatedEi".as_ptr(),
        function: updated as *const c_void,
        why: c"mii:u service; the empty database never changes".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database14IsFullDatabaseEv".as_ptr(),
        function: full as *const c_void,
        why: c"mii:u service; empty, so not full".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database8GetCountEi".as_ptr(),
        function: count_bs as *const c_void,
        why: c"mii:u service; the player's Miis and the six default Miis".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database3GetEPiPNS0_15CharInfoElementEii".as_ptr(),
        function: get_elements_bs as *const c_void,
        why: c"mii:u service; the six default Miis".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database3GetEPiPNS0_8CharInfoEii".as_ptr(),
        function: get_bs as *const c_void,
        why: c"mii:u service; the six default Miis".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database8GetIndexEPiRKNS0_8CharInfoE".as_ptr(),
        function: index_bs as *const c_void,
        why: c"mii:u service; the player's Miis by create ID".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database12UpdateLatestEPNS0_8CharInfoEi".as_ptr(),
        function: latest_bs as *const c_void,
        why: c"mii:u service; the player's Miis by create ID".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database11BuildRandomEPNS0_8CharInfoERKNS0_10RandomDescE".as_ptr(),
        function: random as *const c_void,
        why: c"mii:u service; the default Mii".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database12BuildDefaultEPNS0_8CharInfoEi".as_ptr(),
        function: build_default as *const c_void,
        why: c"mii:u service; default Mii <index>".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database6FormatEv".as_ptr(),
        function: format as *const c_void,
        why: c"mii:u service; the database is already empty".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii8Database6ImportEPKvm".as_ptr(),
        function: import_db_bs as *const c_void,
        why: c"mii:u service; importing needs the system's test mode".as_ptr(),
    },
    ForceEntry {
        name: c"_ZNK2nn3mii8Database6ExportEPvm".as_ptr(),
        function: export_bs as *const c_void,
        why: c"mii:u service; nothing to export".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii9AppendMiiEPi".as_ptr(),
        function: append_bs as *const c_void,
        why: c"MiiEdit applet; cancelled".as_ptr(),
    },
    ForceEntry {
        name: c"_ZN2nn3mii11ShowMiiEditEv".as_ptr(),
        function: edit_bs as *const c_void,
        why: c"MiiEdit applet; closed at once".as_ptr(),
    },
];
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn database_service() {
    let obj = std::ptr::null_mut();
    assert_eq!(init(obj), 0);
    assert_eq!(avail(obj), 1);
    assert_eq!(updated(obj, 1), 0);
    assert_eq!(full(obj), 0);
    assert_eq!(format(obj), 0);
    assert_eq!(count(obj, 2), 6);
    let mut info = PnMiiInfo { bytes: [0; 0x58] };
    let mut n = -1;
    let mut buf = [0; 0x5c];
    unsafe {
        assert_eq!(build_default(obj, &mut info, 0), 0);
        assert_eq!(get::<false>(obj, &mut n, buf.as_mut_ptr(), 1, 2), 0);
        assert_eq!(n, 1);
        assert_eq!(buf[..0x58], info.bytes);
        assert_eq!(get::<true>(obj, &mut n, buf.as_mut_ptr(), 1, 2), 0);
        assert_eq!(buf[..0x58], info.bytes);
        assert_eq!(latest(obj, &mut info, 2), NOT_FOUND);
        assert_eq!(index(obj, &mut n, std::ptr::null()), NOT_FOUND);
        assert_eq!(n, -1);
    }
    assert_eq!(import_db(obj, obj, 0), TEST_MODE);
    assert_eq!(export(obj, obj, 0), TEST_MODE);
    assert_eq!(append(&mut n), 0xe7e);
    assert_eq!(n, -1);
    assert_eq!(edit(), 0);
    fin(obj);
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn model_files() {
    let dir = std::env::temp_dir().join(format!("pn-mii-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { dm_mii_standin(path.as_ptr()) }, 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 6);
    for (name, size) in [
        ("ShapeHigh.dat", PN_MII_SHAPE_FILE),
        ("NXTextureMidLinear.dat", PN_MII_TEXTURE_FILE),
    ] {
        assert_eq!(std::fs::read(dir.join(name)).unwrap().len(), size);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
