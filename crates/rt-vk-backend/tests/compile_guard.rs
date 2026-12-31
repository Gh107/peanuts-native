// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The guard of the pipelines made outside the preparing step: every way a run can end, and its files. A death is a new
// open: the page is in the file at every moment, as the mapping's is on the phone.

use std::ffi::{CString, c_int};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::{Mutex, MutexGuard};

use rt_pso::compile_guard::{
    self, Compile, Entry, PN_COMPILE_CAREFUL, PN_COMPILE_CAREFUL_COMPUTE, PN_COMPILE_COMPUTE,
    PN_COMPILE_HITS, PN_COMPILE_LIST_MAX, PN_COMPILE_OPTIMIZED, PN_COMPILE_PIPELINE,
    PN_COMPILE_SLOTS, PN_COMPILE_WORDS, PnCompileDriver, app_build, build_of, careful,
    careful_made, claim, clear, contain_crashes, driver_code, judge, list_bytes, merge, module_at,
    new_process, open, open_in, phone, pn_compile_crashed, pn_compile_ended, pn_compile_hold,
    pn_compile_open, read_list, set_driver, shared_base, vendor_compiler,
};
use rt_vk_backend::pipeline::compile::{self, PN_COMPILE_LEFT_OUT, PN_COMPILE_OFF};

const SEGV: c_int = 11;
const ALARM: c_int = 14;

/// The guard is process-wide: the tests that open it run one at a time, each in a folder of its own.
static LOCK: Mutex<()> = Mutex::new(());

struct Run {
    dir: PathBuf,
    base: CString,
    driver: u32,
    library: u64,
    _one: MutexGuard<'static, ()>,
}

impl Run {
    fn new(name: &str) -> Self {
        let one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("pn-compile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = CString::new(dir.join("pc.bin").to_str().unwrap()).unwrap();
        let r = Self {
            dir,
            base,
            driver: 49,
            library: 7,
            _one: one,
        };
        r.start(true);
        r
    }

    /// A new start: the run before ended here, however the test left it.
    fn start(&self, on: bool) {
        compile::leave(0, false); // (a new process has no compile under way on this thread)
        let uuid = [3u8; 16];
        let d = PnCompileDriver {
            name: c"GPU".as_ptr(),
            chain: c"c05270ff846b".as_ptr(),
            uuid: uuid.as_ptr(),
            entry: null(),
            library: self.library,
            vendor: 1,
            device: 2,
            version: self.driver,
            hook: None,
        };
        // SAFETY: valid pointers for the call.
        unsafe { pn_compile_open(self.base.as_ptr(), on, &d) };
        set_driver(&[(0x1000, 0x2000), (0x5000, 0x6000)]);
    }

    fn file(&self, ext: &str) -> PathBuf {
        self.dir.join(format!("pc.bin.{ext}"))
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Asks the guard for a pipeline and, unless it is left out, goes into the driver with it (as the table's entry does):
/// the slot, or the guard's answer.
fn enter_kind(kind: u32, vs: u64, state: u32) -> c_int {
    let (sh, state) = ([vs, 0, vs + 1], state.to_ne_bytes());
    let t = compile::enter(kind, &sh, &state);
    if t < 0 {
        return t;
    }
    let what = Compile::of(kind, &sh, &state);
    claim(&what).map_or(PN_COMPILE_OFF, |i| i as c_int)
}

/// Back from the driver.
fn leave(slot: c_int, done: bool) {
    if let Ok(i) = usize::try_from(slot) {
        clear(i);
    }
    compile::leave(0, done);
}

/// An address in the driver's code, and one in the engine's.
const IN_DRIVER: u64 = 0x1800;
const IN_ENGINE: u64 = 0x9000;

fn enter(vs: u64) -> c_int {
    enter_kind(PN_COMPILE_PIPELINE, vs, 0)
}

/// Whether the pipeline is left out; a compile that is not is made.
fn out(vs: u64) -> bool {
    let t = enter(vs);
    leave(t, true);
    t == PN_COMPILE_LEFT_OUT
}

fn words(p: &Path) -> Vec<u64> {
    std::fs::read(p)
        .unwrap()
        .chunks_exact(8)
        .map(|c| u64::from_ne_bytes(c.try_into().unwrap()))
        .collect()
}

#[test]
fn a_clean_exit_leaves_nothing_out() {
    let r = Run::new("clean");
    for _ in 0..3 {
        assert!(!out(1), "made");
        r.start(true);
    }
    for _ in 0..3 {
        assert!(enter(1) >= 0);
        pn_compile_ended(); // Stop, or the host returned, with a background compile in flight
        r.start(true);
        new_process(); // (the page's state back to a run's)
    }
    assert!(!out(1));
    assert!(!r.file("skip").exists());
}

#[test]
fn a_crash_on_a_compiling_thread_leaves_out_its_pipeline_alone() {
    let r = Run::new("known");
    assert!(enter(1) >= 0);
    std::thread::spawn(|| {
        assert!(enter(3) >= 0);
        pn_compile_crashed(SEGV, IN_DRIVER, 0);
    })
    .join()
    .unwrap();
    pn_compile_crashed(SEGV, IN_DRIVER, 0); // a later one on another compiling thread is not the cause
    r.start(true);
    assert!(out(3), "one crash is enough");
    assert!(!out(1), "in flight at the crash, innocent");
    assert_eq!(
        enter_kind(PN_COMPILE_PIPELINE, 3, 1),
        0,
        "the same shaders with another state"
    );
    leave(0, true);
    assert_eq!(
        enter_kind(PN_COMPILE_OPTIMIZED, 3, 0),
        0,
        "its optimized twin is a compile of its own"
    );
    leave(0, true);
    r.start(true);
    assert!(out(3), "and at every later start");
}

#[test]
fn a_crash_on_an_unknown_thread_takes_two_hits() {
    let r = Run::new("unknown");
    for hit in 1..=2 {
        assert!(enter(1) >= 0 && enter(3) >= 0, "hit {hit}: still compiled");
        // the driver's own compiler thread
        std::thread::spawn(|| pn_compile_crashed(SEGV, IN_DRIVER, 0))
            .join()
            .unwrap();
        r.start(true);
    }
    assert!(out(1) && out(3));
}

#[test]
fn a_crash_elsewhere_blames_no_compile() {
    let r = Run::new("elsewhere");
    assert!(enter(1) >= 0);
    let mut page = words(&r.file("inflight"));
    let stamp = page[1];
    assert_eq!(judge(&page, stamp).len(), 1, "killed: suspected");
    page[3] = (SEGV as u64) << 32 | 0xffff;
    assert_eq!(
        judge(&page, stamp),
        [],
        "a crash on another thread outside the driver"
    );
    page[4] = 1;
    assert_eq!(
        judge(&page, stamp)[0].1,
        1,
        "in the driver, on a thread of its own: suspected"
    );
}

#[test]
fn a_kill_is_forgiven_once_and_a_made_pipeline_is_cleared() {
    let r = Run::new("kill");
    assert!(enter(1) >= 0);
    r.start(true);
    assert!(!out(1), "one kill leaves nothing out, and it was made now");
    assert!(enter(1) >= 0);
    r.start(true);
    let t = enter(1);
    assert!(t >= 0, "the second kill was not in a row");
    leave(t, false); // a cache-only try that missed clears no suspect
    assert!(enter(1) >= 0);
    pn_compile_crashed(ALARM, 0, 0); // a watchdog ended a compile that hangs
    r.start(true);
    assert!(out(1), "two in a row");
}

/// The link fails and the pipeline is compiled whole, within the compile of the linked one: making it clears both.
#[test]
fn a_pipeline_made_whole_after_a_failed_link_is_no_suspect() {
    let r = Run::new("link");
    let both = || (enter(1), enter_kind(PN_COMPILE_OPTIMIZED, 1, 0));
    let suspects = || words(&r.file("skip")).len().saturating_sub(2) / 8;
    let _killed = both();
    r.start(true);
    compile::leave(0, false); // (both compiles of the run before, as a new process has none)
    assert_eq!(suspects(), 2);
    let (linked, whole) = both();
    leave(whole, true);
    assert_eq!(suspects(), 1);
    leave(linked, true);
    assert_eq!(suspects(), 0);
}

#[test]
fn a_kill_in_the_background_is_no_death() {
    let r = Run::new("background");
    pn_compile_hold(true);
    for _ in 0..3 {
        assert!(enter(1) >= 0);
        r.start(true);
    }
    pn_compile_hold(false);
    assert!(!out(1));
    assert!(!r.file("skip").exists());
}

#[test]
fn an_end_stays_one_whatever_the_app_does_meanwhile() {
    let r = Run::new("end");
    for _ in 0..200 {
        std::thread::scope(|s| {
            s.spawn(|| (0..20).for_each(|i| pn_compile_hold(i % 2 == 0)));
            s.spawn(|| pn_compile_ended());
        });
        clear(0); // (hosts without the mapping write the page at a change)
        assert_eq!(words(&r.file("inflight"))[2], 2);
        new_process();
    }
}

#[test]
fn another_driver_library_or_switch_forgets_the_list() {
    let mut r = Run::new("driver");
    let crash = |r: &Run| {
        assert!(enter(1) >= 0);
        pn_compile_crashed(SEGV, IN_DRIVER, 0);
        r.start(true);
        assert!(out(1));
    };
    crash(&r);
    r.start(false);
    assert_eq!(
        enter(1),
        PN_COMPILE_OFF,
        "DM_VK_PSO_PREP_GUARD=0 tries it again"
    );
    r.start(true);
    assert!(out(1));
    r.driver = 50;
    r.start(true);
    assert!(!out(1), "a new driver");
    crash(&r);
    r.library = 8;
    r.start(true);
    assert!(!out(1), "a new shader library");
    // what a run on the old driver left in flight says nothing about the new one
    assert!(enter(1) >= 0);
    pn_compile_crashed(SEGV, IN_DRIVER, 0);
    r.driver = 51;
    r.start(true);
    assert!(!out(1));
    crash(&r);
    std::fs::remove_file(r.file("skip")).unwrap(); // the app's Storage page
    let _ = std::fs::remove_file(r.file("inflight"));
    r.start(true);
    assert!(!out(1), "cleared by the player");
}

/// Each careful pipeline the driver crashes in costs a start.
#[test]
fn careful_pipelines_are_given_up_after_two_when_none_was_made() {
    let mut r = Run::new("careful");
    let crash = |r: &Run, kind, vs| {
        assert!(enter_kind(kind, vs, 0) >= 0);
        pn_compile_crashed(SEGV, IN_DRIVER, 0);
        r.start(true);
    };
    let careful = || careful(PN_COMPILE_CAREFUL);
    let dispatches = || rt_pso::compile_guard::careful(PN_COMPILE_CAREFUL_COMPUTE);
    crash(&r, PN_COMPILE_PIPELINE, 1);
    crash(&r, PN_COMPILE_CAREFUL, 1);
    crash(&r, PN_COMPILE_CAREFUL_COMPUTE, 1);
    assert!(careful(), "another may be made");
    crash(&r, PN_COMPILE_CAREFUL, 2);
    leave(enter_kind(PN_COMPILE_CAREFUL, 3, 0), true);
    assert!(!careful(), "refused is not made");
    r.start(true);
    assert!(!careful(), "at the next start too");
    assert!(dispatches(), "one compute pipeline was left out, not two");
    careful_made(PN_COMPILE_CAREFUL_COMPUTE);
    r.start(true);
    crash(&r, PN_COMPILE_CAREFUL_COMPUTE, 2);
    assert!(dispatches(), "one of them was made");
    assert!(!careful(), "which says nothing about the draws'");
    r.driver = 50;
    r.start(true);
    assert!(careful(), "another driver");

    crash(&r, PN_COMPILE_PIPELINE, 1);
    leave(enter_kind(PN_COMPILE_CAREFUL, 1, 0), true);
    careful_made(PN_COMPILE_CAREFUL);
    r.start(true);
    for vs in 2..5 {
        crash(&r, PN_COMPILE_CAREFUL, vs);
        assert!(careful(), "one was made");
    }
    crash(&r, PN_COMPILE_CAREFUL_COMPUTE, 1);
    crash(&r, PN_COMPILE_CAREFUL_COMPUTE, 2);
    assert!(careful() && !dispatches(), "each kind by itself");
}

#[test]
fn a_full_list_drops_its_oldest() {
    let c = |k: u64| Compile::of(PN_COMPILE_COMPUTE, &[k], &[]);
    const { assert!(PN_COMPILE_LIST_MAX >= 4096) }; // (each left out took a start that crashed)
    let mut list = Vec::new();
    for k in 0..PN_COMPILE_LIST_MAX as u64 {
        merge(&mut list, &[(c(k), PN_COMPILE_HITS)]);
    }
    let has = |list: &[Entry], k| list.iter().any(|e| e.what == c(k));
    merge(&mut list, &[(c(0), 1)]); // hit again: the newest now
    merge(&mut list, &[(c(9000), 1)]);
    assert!(list.len() == PN_COMPILE_LIST_MAX && has(&list, 9000));
    assert!(has(&list, 0) && !has(&list, 1) && has(&list, 2));
    let made = 1 << 62;
    assert_eq!(
        read_list(&list_bytes(&list, made, 5), 5),
        (list.clone(), made),
        "the file holds a full list"
    );
    assert_eq!(
        list[PN_COMPILE_LIST_MAX - 2].hits,
        PN_COMPILE_HITS,
        "no more hits than it takes"
    );
    merge(&mut list, &[(c(9001), PN_COMPILE_HITS)]);
    assert!(
        !has(&list, 9000) && has(&list, 2) && has(&list, 9001),
        "a suspect goes before one that is left out"
    );
}

#[test]
fn damaged_and_short_files_hold_nothing_false() {
    let r = Run::new("damaged");
    assert!(enter(1) >= 0 && enter(3) >= 0);
    let mut page = words(&r.file("inflight"));
    let stamp = page[1];
    assert_eq!(judge(&page, stamp).len(), 2);
    assert_eq!(judge(&page[..PN_COMPILE_WORDS - 1], stamp), [], "short");
    page[8 + 1] ^= 1;
    assert_eq!(
        judge(&page, stamp).len(),
        1,
        "a damaged slot is left out of it"
    );
    page[16] = u64::MAX;
    assert_eq!(judge(&page, stamp), [], "a slot the run died while filling");
    page[0] = 0;
    assert_eq!(judge(&page, stamp), []);

    let mut list = Vec::new();
    merge(
        &mut list,
        &[
            (Compile::of(0, &[1], &[]), PN_COMPILE_HITS),
            (Compile::of(0, &[2], &[]), PN_COMPILE_HITS),
        ],
    );
    let b = list_bytes(&list, 0, 5);
    let read = |b: &[u8], stamp| read_list(b, stamp).0;
    assert_eq!(
        read(&b[..b.len() - 9], 5),
        list[..1],
        "a cut entry goes, the whole one stays"
    );
    assert_eq!(read(&b, 6), [], "another driver's");
    let mut bad = b.clone();
    bad[16 + 9] ^= 1;
    assert_eq!(read(&bad, 5), list[1..]);
    assert_eq!(read(b"text", 5), []);

    for junk in [&b"junk"[..], &[0xff; 9000]] {
        std::fs::write(r.file("inflight"), junk).unwrap();
        std::fs::write(r.file("skip"), junk).unwrap();
        r.start(true);
        assert!(!out(1) && !out(3));
        assert!(enter(1) >= 0, "and the guard works on");
        pn_compile_crashed(SEGV, IN_DRIVER, 0);
        r.start(true);
        assert!(out(1));
    }
}

#[test]
fn a_second_process_reads_the_list_and_leaves_the_page_alone() {
    let r = Run::new("two");
    let base = r.base.to_str().unwrap();
    open(base, 9, String::new(), |_| true);
    assert!(enter(1) >= 0);
    pn_compile_crashed(SEGV, IN_DRIVER, 0);
    open(base, 9, String::new(), |_| true);
    let t = enter(3);
    let before = words(&r.file("inflight"));
    open(base, 9, String::new(), |_| false); // the first run still has the file
    assert!(out(1), "the list holds for both");
    assert_eq!(enter(5), PN_COMPILE_OFF, "nothing recorded");
    pn_compile_crashed(SEGV, IN_DRIVER, 0);
    leave(t, true);
    assert_eq!(
        words(&r.file("inflight")),
        before,
        "the other run's compile is still in flight there"
    );
}

#[test]
fn threads_have_slots_of_their_own_and_a_full_page_compiles_on() {
    let r = Run::new("slots");
    let t: Vec<c_int> = (0..PN_COMPILE_SLOTS as u64)
        .map(|k| enter(10 * k))
        .collect();
    assert_eq!(t, (0..PN_COMPILE_SLOTS as c_int).collect::<Vec<_>>());
    assert_eq!(enter(7), PN_COMPILE_OFF);
    for t in t {
        leave(t, true);
    }
    std::thread::scope(|s| {
        for k in 0..8u64 {
            s.spawn(move || (0..200).for_each(|i| assert!(!out(1000 * k + i))));
        }
    });
    r.start(true);
    assert!(!r.file("skip").exists(), "every slot was cleared");
}

#[test]
fn a_librarys_addresses_come_from_all_its_mappings() {
    let maps = "10000-20000 r--p 00000000 fe:01 5  /vendor/lib64/egl/libGPU.so\n\
                20000-50000 r-xp 00010000 fe:01 5  /vendor/lib64/egl/libGPU.so\n\
                50000-60000 rw-p 00000000 00:00 0 \n\
                60000-70000 r-xp 00000000 fe:01 6  /system/lib64/libc.so\n";
    assert_eq!(
        module_at(maps, 0x21000),
        Some(((0x10000, 0x50000), "/vendor/lib64/egl/libGPU.so".to_owned()))
    );
    assert_eq!(module_at(maps, 0x55000), None, "no library");
    assert_eq!(module_at("", 0), None);
}

#[test]
fn a_crash_outside_the_drivers_code_needs_two() {
    let r = Run::new("outside");
    for crash in [
        || pn_compile_crashed(SEGV, IN_ENGINE, IN_ENGINE + 8), // the heap's, or ours
        || pn_compile_crashed(6, IN_ENGINE, IN_ENGINE + 8),    // an abort: no memory left
    ] {
        assert!(enter(1) >= 0 && enter(3) >= 0);
        crash();
        r.start(true);
        assert!(!out(1) && !out(3), "once blames nobody for good");
    }
    for _ in 0..2 {
        assert!(enter(1) >= 0);
        pn_compile_crashed(SEGV, IN_ENGINE, 0);
        r.start(true);
    }
    assert!(
        out(1),
        "twice in a row, without the pipeline made in between"
    );
    assert!(!out(3));
    assert!(enter(3) >= 0);
    pn_compile_crashed(SEGV, IN_ENGINE, IN_DRIVER); // libc, called by the driver
    r.start(true);
    assert!(out(3));
    assert!(enter(5) >= 0);
    pn_compile_crashed(SEGV, 0x5010, 0); // the driver's compiler, a library of its own
    r.start(true);
    assert!(out(5));
}

#[test]
fn another_build_of_the_app_is_another_stamp() {
    let r = Run::new("app");
    let lib = r.dir.join("base.apk");
    std::fs::write(&lib, "one").unwrap();
    let maps = format!(
        "10000-20000 r-xp 00000000 fe:01 5 {}\n",
        lib.to_str().unwrap()
    );
    let one = app_build(&maps, 0x10010);
    assert!(
        one != 0 && one == app_build(&maps, 0x1fff0),
        "the same at every start"
    );
    std::fs::write(&lib, "three").unwrap();
    assert_ne!(app_build(&maps, 0x10010), one, "an update");
    assert_eq!(app_build("", 1), 0);
}

#[test]
fn a_crash_of_the_prewarms_whole_build_keeps_the_linked_pipeline() {
    let r = Run::new("prewarm");
    let ahead = compile::kind(true, true, false);
    let draw = compile::kind(false, true, false);
    assert!(enter_kind(ahead, 1, 0) >= 0);
    pn_compile_crashed(SEGV, IN_DRIVER, 0);
    r.start(true);
    assert_eq!(
        enter_kind(ahead, 1, 0),
        PN_COMPILE_LEFT_OUT,
        "not made whole again"
    );
    assert_eq!(enter_kind(PN_COMPILE_OPTIMIZED, 1, 0), PN_COMPILE_LEFT_OUT);
    let t = enter_kind(draw, 1, 0);
    assert!(t >= 0, "linked from its parts");
    leave(t, true);
    // without libraries, and for a mesh pipeline, the whole one is all there is
    assert_eq!(compile::kind(true, false, false), PN_COMPILE_PIPELINE);
    assert_eq!(compile::kind(true, true, true), PN_COMPILE_PIPELINE);
}

#[test]
fn a_crash_beside_another_compile_only_raises_a_suspicion() {
    let r = Run::new("beside");
    assert!(enter(1) >= 0);
    pn_compile_crashed(SEGV, IN_DRIVER, 0);
    let mut page = words(&r.file("inflight"));
    let stamp = page[1];
    assert_eq!(judge(&page, stamp)[0].1, PN_COMPILE_HITS);
    page[5] = 1;
    assert_eq!(judge(&page, stamp)[0].1, 1);
}

#[test]
fn the_drivers_code_is_its_library_and_its_compilers() {
    let maps = "\
1000-2000 r-xp 00000000 fe:01 5                          /vendor/lib64/hw/vulkan.adreno.so
2000-3000 rw-p 00000000 00:00 0                          [anon:scudo:primary]
4000-5000 r--p 00000000 fe:01 6                          /vendor/lib64/libllvm-qgl.so
5000-7000 r-xp 00001000 fe:01 6                          /vendor/lib64/libllvm-qgl.so
8000-9000 r-xp 00000000 fe:01 7                          /vendor/lib64/libgsl.so
9000-a000 r-xp 00000000 fe:01 8                          /system/lib64/libLLVM_android.so
b000-c000 r-xp 00000000 fe:01 9                          /data/My drivers/Turnip v32/libvulkan_freedreno.so
d000-e000 r-xp 00000000 fe:01 10                         /data/My drivers/Other one/libllvm.so
";
    assert_eq!(
        driver_code(maps, 0x1010),
        [(0x1000, 0x2000), (0x4000, 0x7000)]
    );
    assert_eq!(
        driver_code(maps, 0xb010),
        [(0xb000, 0xc000)],
        "a folder with spaces"
    );
    assert_eq!(
        module_at(maps, 0xb010).unwrap().1,
        "/data/My drivers/Turnip v32/libvulkan_freedreno.so"
    );
    assert!(driver_code(maps, 0x2010).is_empty() && driver_code("", 1).is_empty());
}

/// A Xiaomi with Arm's compiler: a small library of the system's that leads to it, one the player installed that does,
/// and one that holds a compiler of its own.
const ARM_MAPS: &str = "\
1000-2000 r-xp 00000000 fe:01 5                          /vendor/lib64/hw/vulkan.mt6899.so
10000-20000 r--p 00000000 fe:01 6                        /vendor/lib64/egl/mt6899/libGLES_mali.so
20000-90000 r-xp 00010000 fe:01 6                        /vendor/lib64/egl/mt6899/libGLES_mali.so
a0000-b0000 r-xp 00000000 fe:01 7                        /system/lib64/libvulkan.so
c0000-d0000 r-xp 00000000 fe:01 8                        /data/data/app/files/gpu_drivers/MC7/libvulkan_mc7_vendor.so
e0000-f0000 r-xp 00000000 fe:01 9                        /data/data/app/files/gpu_drivers/r49/libGLES_mali.so
";
const IN_SMALL: u64 = 0x1010;
const IN_PHONE: u64 = 0x62680;
const IN_BRIDGE: u64 = 0xc0010;
const IN_ALONE: u64 = 0xe0010;

/// A start with the driver whose function is at `entry`: its files and what it says of itself are its own.
fn start_with(r: &Run, entry: u64) {
    start_as(r, entry, entry as u32, 7);
}

fn start_as(r: &Run, entry: u64, version: u32, library: u64) {
    compile::leave(0, false);
    let name = match entry {
        IN_BRIDGE => "-MC7",
        IN_ALONE => "-r49",
        _ => "",
    };
    let base = r.dir.join(format!("vk_pipelines{name}-fp0.bin"));
    let uuid = [version as u8; 16];
    let d = PnCompileDriver {
        name: c"GPU".as_ptr(),
        chain: null(),
        uuid: uuid.as_ptr(),
        entry: entry as *const _,
        library,
        vendor: version,
        device: version,
        version,
        hook: None,
    };
    vendor_compiler(true);
    contain_crashes(false); // (tests/contain.rs)
    // SAFETY: valid pointers for the call.
    unsafe { open_in(ARM_MAPS, base.to_str().unwrap(), &d, |_| true) };
    vendor_compiler(false);
}

#[test]
fn the_phones_library_is_the_same_whichever_driver_leads_there() {
    let of = |entry| phone(ARM_MAPS, entry).unwrap();
    let system = of(IN_PHONE);
    assert_eq!(system.code, [(0x10000, 0x90000)]);
    assert!(system.own_driver);
    assert_eq!(of(IN_SMALL), system, "the small library is not stamped");
    let bridge = of(IN_BRIDGE);
    assert_eq!((bridge.build, &bridge.code), (system.build, &system.code));
    assert!(!bridge.own_driver && !of(IN_ALONE).own_driver);
    assert_eq!(phone("", 1), None);
}

#[test]
fn two_copies_of_a_library_are_two_ranges() {
    let maps = "\
1000-2000 r--p 00000000 fe:01 6                          /vendor/lib64/egl/libGLES_mali.so
2000-5000 r-xp 00001000 fe:01 6                          /vendor/lib64/egl/libGLES_mali.so
6000-7000 r-xp 00000000 fe:01 7                          /system/lib64/libc.so
8000-9000 r--p 00000000 fe:01 6                          /vendor/lib64/egl/libGLES_mali.so
9000-c000 r-xp 00001000 fe:01 6                          /vendor/lib64/egl/libGLES_mali.so
";
    assert_eq!(
        phone(maps, 0x2010).unwrap().code,
        [(0x1000, 0x5000), (0x8000, 0xc000)]
    );
    assert_eq!(driver_code(maps, 0x9010), [(0x8000, 0xc000)]);
    assert_eq!(
        module_at(maps, 0x6010).unwrap().1,
        "/system/lib64/libc.so",
        "what lies between them is not the driver's"
    );
}

#[test]
fn another_build_of_the_compiler_is_told_by_its_first_page() {
    let r = Run::new("build");
    let lib = r.dir.join("libGLES_mali.so");
    let path = lib.to_str().unwrap();
    std::fs::write(&lib, [1; 9000]).unwrap();
    let one = build_of(path);
    assert_eq!(build_of(path), one);
    let mut two = [1; 9000];
    two[600] = 2; // (as long as before, another build ID)
    std::fs::write(&lib, two).unwrap();
    assert_ne!(build_of(path), one);
}

#[test]
fn shared_compiler_list_uses_the_native_path_separator() {
    let dir = Path::new("cache").join("game");
    let custom = dir.join("vk_pipelines-installed-fp0.bin");
    let system = dir.join("vk_pipelines-fp0.bin");
    assert_eq!(
        shared_base(custom.to_str().unwrap()),
        system.to_str().unwrap()
    );
}

#[test]
fn the_phones_list_lies_beside_the_systems_files() {
    let system = "/t/0100CBF022E18000/vk_pipelines-fp0.bin";
    for name in ["-fp0", "-MC7-241-TURBO60-ID9-fp0", "-a-fp1-b-fp0"] {
        let base = format!("/t/0100CBF022E18000/vk_pipelines{name}.bin");
        assert_eq!(shared_base(&base), system);
    }
    for own in ["/t/vk_pipelines-fp0/my.bin", "my-fp0.bin", ""] {
        assert_eq!(shared_base(own), own, "a path the player gave");
    }
}

/// NBA 2K26 on a Mali-G720: a crash with the installed driver, the next start with the system's, the same compiler. The
/// two say different things of themselves.
#[test]
fn a_crash_in_the_phones_library_counts_for_every_driver_that_leads_there() {
    let r = Run::new("shared");
    start_with(&r, IN_BRIDGE);
    assert!(enter(1) >= 0);
    pn_compile_crashed(SEGV, IN_PHONE, 0);
    start_with(&r, IN_PHONE);
    assert!(out(1) && !out(3), "that pipeline only");
    assert!(enter(5) >= 0);
    pn_compile_crashed(SEGV, IN_PHONE, 0);
    start_with(&r, IN_BRIDGE);
    assert!(
        out(1) && out(5),
        "it crashed there itself, so it leads there"
    );
    start_with(&r, IN_SMALL);
    assert!(out(1) && out(5));
    start_with(&r, IN_ALONE);
    assert!(!out(1) && !out(5), "a compiler of its own, as far as known");
    start_as(&r, IN_PHONE, 1, 8);
    assert!(!out(1), "another shader library starts anew");
}

#[test]
fn a_crash_in_the_installed_drivers_own_code_stays_with_it() {
    for (name, entry) in [("bridge", IN_BRIDGE), ("alone", IN_ALONE)] {
        let r = Run::new(name);
        for (kind, vs) in [
            (PN_COMPILE_PIPELINE, 1),
            (PN_COMPILE_CAREFUL, 1),
            (PN_COMPILE_CAREFUL, 3),
        ] {
            start_with(&r, entry);
            assert!(enter_kind(kind, vs, 0) >= 0);
            pn_compile_crashed(SEGV, entry, IN_PHONE); // (called back from the phone's, say)
        }
        start_with(&r, IN_PHONE);
        assert!(!out(1), "{name}: the system's driver makes it");
        assert!(careful(PN_COMPILE_CAREFUL), "{name}: and careful ones");
        assert!(enter_kind(PN_COMPILE_CAREFUL, 1, 0) >= 0);
        leave(-1, false);
        start_with(&r, entry);
        assert!(out(1), "{name}: with the driver itself it is left out");
        assert!(!careful(PN_COMPILE_CAREFUL));
    }
}

#[test]
fn only_a_sure_crash_enters_the_phones_list() {
    let r = Run::new("sure");
    let list = r.dir.join("vk_pipelines-fp0.bin.phone.skip");
    let crashes: [fn(); 5] = [
        || pn_compile_crashed(SEGV, IN_ENGINE, IN_PHONE), // libc, called by the compiler
        || pn_compile_crashed(6, IN_ENGINE, IN_PHONE),
        || pn_compile_hold(false), // (killed: no word at all)
        || {
            pn_compile_ended(); // the player's Stop, then a crash while everything is taken down
            pn_compile_crashed(SEGV, IN_PHONE, 0);
        },
        || {
            compile_guard::overlap(true);
            pn_compile_crashed(SEGV, IN_PHONE, 0);
        },
    ];
    for (i, crash) in crashes.into_iter().enumerate() {
        start_with(&r, IN_BRIDGE);
        new_process();
        assert!(enter(10 + i as u64) >= 0);
        crash();
        assert_eq!(words(&list).len(), 2, "{i}");
    }
    new_process();
    // a crash on a thread that compiles nothing
    start_with(&r, IN_BRIDGE);
    assert!(enter(30) >= 0);
    std::thread::spawn(|| pn_compile_crashed(SEGV, IN_PHONE, 0))
        .join()
        .unwrap();
    assert_eq!(words(&list).len(), 2);

    // a damaged list is written anew, and takes the next one
    std::fs::write(&list, [7; 99]).unwrap();
    start_with(&r, IN_PHONE);
    assert_eq!(words(&list).len(), 2);
    assert!(enter(40) >= 0);
    pn_compile_crashed(SEGV, IN_PHONE, 0);
    let mut cut = std::fs::read(&list).unwrap();
    cut.extend([1; 9]); // (a second one that did not get to its end)
    std::fs::write(&list, cut).unwrap();
    start_with(&r, IN_PHONE);
    assert!(out(40));
    assert_eq!(words(&list).len(), 10);
}

#[test]
fn a_careful_pipeline_the_phones_compiler_took_counts_for_the_other_driver() {
    let r = Run::new("took");
    for vs in [1, 3] {
        start_with(&r, IN_PHONE);
        assert!(enter_kind(PN_COMPILE_CAREFUL, vs, 0) >= 0);
        pn_compile_crashed(SEGV, IN_PHONE, 0);
    }
    start_with(&r, IN_PHONE);
    assert!(!careful(PN_COMPILE_CAREFUL));
    careful_made(PN_COMPILE_CAREFUL);
    assert!(enter(5) >= 0);
    pn_compile_crashed(SEGV, IN_PHONE, 0); // (the list still takes one after the flag went in)
    std::fs::remove_file(r.dir.join("vk_pipelines-fp0.bin.skip")).unwrap();
    start_with(&r, IN_PHONE);
    assert!(out(5) && careful(PN_COMPILE_CAREFUL));
}

/// An installed driver may change what the compiler is given: that its careful pipelines crash too says nothing about
/// those of the system's driver.
#[test]
fn a_careful_crash_below_an_installed_driver_stays_with_it() {
    let r = Run::new("careful-below");
    for vs in [1, 3] {
        for kind in [PN_COMPILE_PIPELINE, PN_COMPILE_CAREFUL] {
            start_with(&r, IN_BRIDGE);
            assert!(enter_kind(kind, vs, 0) >= 0);
            pn_compile_crashed(SEGV, IN_PHONE, 0);
        }
    }
    start_with(&r, IN_PHONE);
    assert!(out(1) && out(3), "the pipelines themselves are left out");
    assert!(careful(PN_COMPILE_CAREFUL), "careful ones are tried");
    for vs in [1, 3] {
        let t = enter_kind(PN_COMPILE_CAREFUL, vs, 0);
        assert!(t >= 0, "{vs} is drawn in the careful form");
        leave(t, true);
    }
    start_with(&r, IN_BRIDGE);
    assert_eq!(enter_kind(PN_COMPILE_CAREFUL, 1, 0), PN_COMPILE_LEFT_OUT);
    assert!(!careful(PN_COMPILE_CAREFUL), "this driver has none left");
}

/// `DM_VK_PSO_SLOTS=2`: nobody waits, and nobody notes that two are inside.
#[test]
fn a_crash_beside_another_compile_stays_out_of_the_phones_list() {
    let r = Run::new("parallel");
    let list = r.dir.join("vk_pipelines-fp0.bin.phone.skip");
    start_with(&r, IN_BRIDGE);
    let other = Compile::of(PN_COMPILE_PIPELINE, &[9], &[]);
    let beside = std::thread::spawn(move || claim(&other)).join().unwrap();
    assert!(beside.is_some() && enter(1) >= 0);
    pn_compile_crashed(SEGV, IN_PHONE, 0);
    assert_eq!(words(&list).len(), 2);
    start_with(&r, IN_PHONE);
    assert!(!out(1), "it may be healthy");
    start_with(&r, IN_BRIDGE);
    assert!(out(1), "in the driver's own list as before");
}

#[test]
fn a_list_that_ends_in_half_an_entry_takes_none() {
    for (name, late) in [("torn", false), ("torn-late", true)] {
        let r = Run::new(name);
        let list = r.dir.join("vk_pipelines-fp0.bin.phone.skip");
        start_with(&r, IN_BRIDGE);
        let tear = || {
            let mut b = std::fs::read(&list).unwrap();
            b.extend([1; 9]);
            std::fs::write(&list, b).unwrap();
        };
        if late {
            tear(); // (a run that was still ending)
        } else {
            tear();
            std::fs::create_dir(r.dir.join("vk_pipelines-fp0.bin.phone.skip.tmp")).unwrap();
            start_with(&r, IN_BRIDGE); // it cannot be written anew
        }
        let before = std::fs::read(&list).unwrap();
        assert!(enter(1) >= 0);
        pn_compile_crashed(SEGV, IN_PHONE, 0);
        assert_eq!(std::fs::read(&list).unwrap(), before, "{name}");
        start_with(&r, IN_BRIDGE);
        assert!(out(1), "{name}: kept in the driver's own list instead");
    }
}

#[test]
fn another_builds_list_that_cannot_be_replaced_takes_none() {
    let r = Run::new("stale");
    let list = r.dir.join("vk_pipelines-fp0.bin.phone.skip");
    std::fs::write(&list, [7; 16]).unwrap();
    std::fs::create_dir(r.dir.join("vk_pipelines-fp0.bin.phone.skip.tmp")).unwrap();
    start_with(&r, IN_BRIDGE);
    assert!(enter(1) >= 0);
    pn_compile_crashed(SEGV, IN_PHONE, 0);
    assert_eq!(std::fs::read(&list).unwrap(), [7; 16]);
    start_with(&r, IN_BRIDGE);
    assert!(out(1), "kept in the driver's own list instead");
}
