// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's own checks and diagnostics (`rt-vk-backend` `diag/host`) on a software driver, one process each: the replay and
//! its switches are read once.
#![cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-replay"))]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

const ICD: &str = "/usr/share/vulkan/icd.d/lvp_icd.json";

unsafe extern "C" {
    fn nxhost_vk_selftest(window: *mut c_void, frames: c_int) -> c_int;
    fn nxhost_replay(argc: c_int, argv: *const *const c_char) -> c_int;
    fn vka_init() -> c_int;
    fn profile_rt_load(path: *const c_char) -> *const c_char;
    fn nvn_new_serial() -> u64;
    fn pn_tex_layout(d: *const Description, switch2: bool, out: *mut [u64; 5]);
    fn gpb_tex_init(t: *const Texture);
    fn gpb_tex_cpu_written(t: *const Texture);
    fn gpb_pool_add(mem: *const u8, size: u64);
    fn gpb_pool_need(mem: *const u8, size: u64, why: *const c_char);
    fn gpb_queue_activate(queue: u64);
    fn gpb_sub_begin();
    fn gpb_exec(list: *const u64);
    fn gpb_sub_commit() -> u64;
    fn gpb_finish();
    fn nvn_cap_submit(n: c_int, handles: *const u64);
    fn nvn_cap_submit_end();
    fn nvn_cap_present(t: *const Texture, crop: *const c_int);
    fn gpb_set_frame(frame: u64);
    fn dm_gfx_ctl(line: *const c_char) -> c_int;
    fn dm_gfx_ctl_env(key: *const c_char, value: *const c_char);
    fn nxhost_env_str(key: *const c_char, out: *mut c_char, n: usize) -> c_int;
    fn nxhost_conformance_run(
        filter: *const c_char,
        to: *const c_char,
        shadow: c_int,
        decoded_bcn: c_int,
        dummies: c_int,
    ) -> c_int;
    fn nxhost_vk_readiness(to: *mut c_char, n: c_int) -> c_int;
    fn nxhost_vk_hal_probe(to: *mut c_char, n: c_int) -> c_int;
    fn vka_perf_thread(nice: c_int);
    fn vka_perf_frame(period_s: f64);
    fn gpb_frame_extra(frame: u64, to: *mut c_char, n: usize);
    fn gpb_gpu_extra(frame: u64, to: *mut c_char, n: usize);
    fn vka_fn(name: *const c_char) -> *const c_void;
    fn vka_tex_acquire(serial: u64) -> *mut c_void;
    fn vka_ctl_shot_record(cmd: Handle, im: *mut c_void, f: i32, x: i32, y: i32, w: i32, h: i32);
    fn vka_ctl_shot_done(fence: u64);
    fn vka_replay_device() -> Device;
    fn mmap(at: *mut u8, n: usize, access: c_int, flags: c_int, fd: c_int, from: i64) -> *mut u8;
}

type Handle = *mut c_void;

/// `PnVkbReplayDevice`, as far as this needs it.
#[repr(C)]
struct Device {
    physical: Handle,
    device: Handle,
    queue: Handle,
    rest: [u64; 16],
}

/// `PnNvnTexDesc`: target, format, flags, samples, width, height, depth, levels, stride, block height.
type Description = [u32; 10];

/// `PnNvnTexture`
#[repr(C)]
struct Texture {
    magic: [u8; 4],
    d: Description,
    built: [u8; 4],
    layout: [u64; 5],
    mem: *mut u8,
    pool: *mut c_void,
    offset: i64,
    packaged: [u8; 8],
    serial: u64,
}

/// What a process of its own says and whether it ended well; `None` where there is no software driver.
fn run(mut command: Command, env: &[(&str, &str)]) -> Option<(bool, String)> {
    if std::env::var_os("VK_ICD_FILENAMES").is_none() {
        if !Path::new(ICD).is_file() {
            eprintln!("skipped: no lavapipe ({ICD})");
            return None;
        }
        command.env("VK_ICD_FILENAMES", ICD);
    }
    let home =
        std::env::temp_dir().join(format!("desktop-checks-{}-{:p}", std::process::id(), &env));
    std::fs::create_dir_all(&home).unwrap();
    command.env("HOME", &home).envs(env.iter().copied());
    let out = command.output().unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    let said = [out.stdout, out.stderr].map(|s| String::from_utf8_lossy(&s).into_owned());
    Some((out.status.success(), said.concat()))
}

/// The test `name` below, which is left out of a plain run.
fn alone(name: &str, env: &[(&str, &str)]) -> Option<(bool, String)> {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "--nocapture", name]);
    run(command, env)
}

fn conformance(filter: &str, env: &[(&str, &str)]) -> Option<(bool, String)> {
    let report = std::env::temp_dir().join(format!(
        "desktop-checks-{}-{filter}json",
        std::process::id()
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_desktop-host"));
    command
        .args(["--direct", "--filter", filter, "--out"])
        .arg(&report);
    let said = run(command, env);
    let _ = std::fs::remove_file(report);
    said
}

#[test]
#[ignore = "run by the_selftest_passes"]
fn selftest() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    // SAFETY: no window.
    assert_eq!(unsafe { nxhost_vk_selftest(null_mut(), 3) }, 0);
}

#[test]
fn the_selftest_passes() {
    let Some((ok, said)) = alone("selftest", &[]) else {
        return;
    };
    assert!(ok, "{said}");
    for line in [
        "selftest: frame failures (window, checker, filter, scissor): 0, draws 1, dispatches 1",
        "selftest: DrawTexture failures (mip, samples, scale, condition): 0",
        "selftest: streamed mip: fine aaaaaaaa, copied 55555555, guest copy 55: passed",
        "selftest: 3 frames presented to no window (dropped); 2 graphics + 1 compute pipelines",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
}

#[test]
fn the_nan_scan_counts_a_passs_texels() {
    let Some((ok, said)) = conformance("rg.", &[("DM_VK_NANSCAN", "1,big=0.3")]) else {
        return;
    };
    assert!(ok, "{said}");
    let line = "NaN scan: frame 0 pass 0: 0 NaN + 65536 infinite texels in serial";
    assert!(said.contains(line), "{said}");
    let stats = [("DM_VK_TEX_STATS", "5e1f7e5700000002")];
    let Some((ok, said)) = conformance("tex.rgba", &stats) else {
        return;
    };
    let line = "4096 texels; above 1/1024 x 50.0% y 50.0% z 50.0% w 50.0%; max x 1 y 1 z 1 w 1";
    assert!(ok && said.contains(line), "{said}");
}

/// A profile as a pack has it, for its title ID: a capture is of a title.
fn profile() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out =
        std::env::temp_dir().join(format!("desktop-checks-{}.profile.bin", std::process::id()));
    let mut python = Command::new("python3");
    python.arg(root.join("engine/peanuts/profile/gen_runtime_profile.py"));
    python.args(["profile", "0100000000010000"]).arg(&out);
    assert!(python.output().unwrap().status.success());
    out
}

fn texture(mem: *mut u8, d: Description) -> &'static Texture {
    let mut layout = [0; 5];
    // SAFETY: a description and room for its layout; the texture stays.
    unsafe {
        pn_tex_layout(&d, false, &mut layout);
        let t = Box::leak(Box::new(Texture {
            magic: *b"TEX\0",
            d,
            built: [0; 4],
            layout,
            mem,
            pool: null_mut(),
            offset: 0,
            packaged: [0; 8],
            serial: nvn_new_serial(),
        }));
        gpb_tex_init(t);
        t
    }
}

/// A texture's address as a record has it.
fn halves(t: &Texture) -> [u32; 2] {
    let at = std::ptr::from_ref(t).addr() as u64;
    [at as u32, (at >> 32) as u32]
}

/// A command list of (op, payload words).
fn list(records: &[(u64, &[u32])]) -> &'static [u64] {
    let mut o = vec![];
    for (op, words) in records {
        let word = |w: &[u32]| u64::from(w[0]) | u64::from(w.get(1).copied().unwrap_or(0)) << 32;
        o.push(op | (8 + 8 * words.len().div_ceil(2) as u64) << 32);
        o.extend(words.chunks(2).map(word));
    }
    o.push(8 << 32); // OP_END
    o.leak()
}

/// The frame `DM_NVN_CAPTURE` asks for: two submissions of clears and copies into one target, the CPU writing the source
/// between them.
#[test]
#[ignore = "run by a_captured_frame_replays"]
fn frame() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    let path = CString::new(std::env::var("DM_PROFILE_PATH").unwrap()).unwrap();
    // SAFETY: memory, textures and lists that stay.
    unsafe {
        assert!(profile_rt_load(path.as_ptr()).is_null());
        assert_eq!(vka_init(), 1);
        let base = mmap(
            std::ptr::without_provenance_mut(0x40_0000_0000),
            4 << 20,
            3,
            0x22,
            -1,
            0,
        );
        gpb_pool_add(base, 4 << 20);
        gpb_pool_need(base, 4 << 20, c"a test".as_ptr());
        let texels = base.add(1 << 20).cast::<u32>();
        (0..64 * 64).for_each(|i| texels.add(i).write(0xff00_0000 | (i as u32 * 977)));
        let source = texture(texels.cast(), [1, 0x25, 0x10, 0, 64, 64, 1, 1, 256, 0]);
        gpb_tex_cpu_written(source);
        let target = texture(base, [1, 0x25, 9, 0, 320, 180, 1, 1, 0, 0]);
        let queue = nvn_new_serial();
        let one = 1f32.to_bits();
        for submit in 0..2u32 {
            let ([from, from_hi], [to, to_hi]) = (halves(source), halves(target));
            let mut pass = [0; 62];
            pass[..4].copy_from_slice(&[1, 0, to, to_hi]);
            let mut copy = [0; 26];
            copy[..4].copy_from_slice(&[from, from_hi, to, to_hi]);
            let at = 100 + 70 * submit;
            copy[13..25].copy_from_slice(&[0, 0, 0, 64, 64, 1, at, 50, 0, 64, 64, 1]);
            let commands = list(&[
                (8, &pass),                                     // OP_SET_RT
                (12, &[0, 0, 65536, 65536]),                    // OP_SCISSOR
                (9, &[0, 15, one * (1 - submit), 0, one, one]), // OP_CLEAR_COLOR
                (12, &[16, 16, 40, 24]),
                (9, &[0, 15, 0, one, 0, one]),
                (36, &copy), // OP_COPY_T2T
            ]);
            texels.add(100).write(0x0101_0101 + submit);
            gpb_tex_cpu_written(source);
            nvn_cap_submit(1, &(commands.as_ptr().expose_provenance() as u64));
            gpb_queue_activate(queue);
            gpb_sub_begin();
            gpb_exec(commands.as_ptr());
            gpb_sub_commit();
            nvn_cap_submit_end();
        }
        nvn_cap_present(target, null());
        gpb_finish();
    }
}

#[test]
#[ignore = "run by a_captured_frame_replays"]
fn replayer() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    let line = format!("nxreplay {}", std::env::var("REPLAY").unwrap());
    let words: Vec<CString> = line
        .split_whitespace()
        .map(|w| CString::new(w).unwrap())
        .collect();
    let words: Vec<_> = words.iter().map(|w| w.as_ptr()).collect();
    // SAFETY: strings, as many as said. It does not come back.
    unsafe { nxhost_replay(words.len() as c_int, words.as_ptr()) };
}

#[test]
fn a_captured_frame_replays() {
    let (profile, folder) = (profile(), std::env::temp_dir());
    let folder = folder.join(format!("desktop-checks-{}-capture", std::process::id()));
    let capture = folder.join("frame.nvncap");
    let ask = format!("1:1:{}", capture.display());
    let env = [
        ("DM_NVN_CAPTURE", &ask[..]),
        ("DM_PROFILE_PATH", profile.to_str().unwrap()),
    ];
    let Some((ok, said)) = alone("frame", &env) else {
        return;
    };
    assert!(
        ok && said.contains("frame 1: 2 submits, 2 segments, 1 regions, 2 textures"),
        "{said}"
    );
    let replay = |what: &str| {
        let line = format!("{} {what}", capture.display());
        alone("replayer", &[("REPLAY", &line), env[1]]).unwrap()
    };
    let (ok, said) = replay("--warm 2 --list --dump-gpu");
    assert!(ok, "{said}");
    for line in [
        "2 textures, 0 programs, 0 descriptor pools, 2 submits; 1 CPU-written textures marked",
        "pool blocks after the frame: 0 of 1024 differ from the live run",
        "320x180x1 layers 1 levels 1 VkFormat 37 NVN format 0x25 gpu-written",
        "MATCH: the replayed frame equals the live frame",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    assert!(folder.join("frame.nvncap.replay2.png").is_file());
    let mut bytes = std::fs::read(&capture).unwrap();
    let chunk = |bytes: &[u8], tag: &[u8]| {
        bytes.windows(4).rposition(|w| w == tag).unwrap() + 32 // its head
    };
    // with one more texture chunk, which ends inside its table of subresources
    let head = size_of::<Texture>() + 40;
    let size = (head + 8) as u64;
    let mut short = vec![0; 32 + head + 8];
    short[..4].copy_from_slice(b"TPIX");
    short[8..16].copy_from_slice(&size.to_le_bytes());
    short[16..24].copy_from_slice(&size.to_le_bytes());
    short[24] = 1; // the first submission's
    short[32 + head - 8] = 1; // one subresource
    short.splice(..0, bytes[..16].iter().copied()); // after the file's start
    short.extend(&bytes[16..]);
    std::fs::write(&capture, short).unwrap();
    let (ok, said) = replay("");
    assert!(
        !ok && said.contains("[RED] nxreplay: texture chunk shorter than its table"),
        "{said}"
    );
    // a byte of the live digest and of the live pixels changed: another frame
    let (digest, pixels) = (chunk(&bytes, b"PRES") + 24, chunk(&bytes, b"LPIX"));
    bytes[digest] ^= 1;
    bytes[pixels + 5] ^= 9;
    std::fs::write(&capture, bytes).unwrap();
    let (ok, said) = replay("");
    assert!(
        !ok && said.contains(
            "1 pixels differ from the live frame (largest byte difference 9, x 1-1 y 0-0)"
        ),
        "{said}"
    );
    let (ok, said) = replay("--max-pixels 1");
    assert!(
        ok && said.contains("MATCH within --max-pixels 1: at most 1 pixels differ"),
        "{said}"
    );
    std::fs::write(&capture, b"no capture, but long enough").unwrap();
    let (ok, said) = replay("");
    assert!(
        !ok && said.contains("[RED] nxreplay: ") && said.contains("not a capture of format 1"),
        "{said}"
    );
    std::fs::remove_dir_all(folder).unwrap();
    std::fs::remove_file(profile).unwrap();
}

/// A command buffer of the replay's device; what `record` puts in it runs before `done` sees its fence.
unsafe fn submitted(record: impl FnOnce(Handle), done: impl FnOnce(u64)) {
    type Make = unsafe extern "C" fn(Handle, *const u64, *const c_void, *mut u64) -> i32;
    type Buffers = unsafe extern "C" fn(Handle, *const u64, *mut Handle) -> i32;
    type Begin = unsafe extern "C" fn(Handle, *const u64) -> i32;
    type End = unsafe extern "C" fn(Handle) -> i32;
    type Submit = unsafe extern "C" fn(Handle, u32, *const u64, u64) -> i32;
    macro_rules! vk {
        ($name:literal as $type:ty) => {
            std::mem::transmute::<*const c_void, $type>(vka_fn($name.as_ptr()))
        };
    }
    // SAFETY: Vulkan's functions of these names, their descriptions as words (each starts with its type and a next pointer).
    unsafe {
        let Device { device, queue, .. } = vka_replay_device();
        let (mut pool, mut fence, mut cmd) = (0, 0, null_mut());
        assert_eq!(
            vk!(c"vkCreateCommandPool" as Make)(device, [39, 0, 0].as_ptr(), null(), &mut pool),
            0
        );
        let one = [40, 0, pool, 1 << 32];
        assert_eq!(
            vk!(c"vkAllocateCommandBuffers" as Buffers)(device, one.as_ptr(), &mut cmd),
            0
        );
        assert_eq!(
            vk!(c"vkCreateFence" as Make)(device, [8, 0, 0].as_ptr(), null(), &mut fence),
            0
        );
        assert_eq!(
            vk!(c"vkBeginCommandBuffer" as Begin)(cmd, [42, 0, 0, 0].as_ptr()),
            0
        );
        record(cmd);
        assert_eq!(vk!(c"vkEndCommandBuffer" as End)(cmd), 0);
        let buffers = [cmd.expose_provenance() as u64];
        let submit = [
            4,
            0,
            0,
            0,
            0,
            1,
            buffers.as_ptr().expose_provenance() as u64,
            0,
            0,
        ];
        assert_eq!(
            vk!(c"vkQueueSubmit" as Submit)(queue, 1, submit.as_ptr(), fence),
            0
        );
        done(fence);
    }
}

/// Control lines over frames without draws, then a screenshot of a texture the CPU wrote.
#[test]
#[ignore = "run by control_lines_are_taken_at_the_next_frame"]
fn control() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    let line = |s: &str| CString::new(s).unwrap();
    // SAFETY: strings, memory and textures that stay.
    unsafe {
        assert_eq!(vka_init(), 1);
        let read = || {
            let mut b = [0 as c_char; 16];
            let set = nxhost_env_str(c"DM_VK_BISECT".as_ptr(), b.as_mut_ptr(), b.len());
            (set != 0).then(|| CStr::from_ptr(b.as_ptr()).to_owned())
        };
        for frame in 1..=20 {
            gpb_set_frame(frame);
            gpb_sub_begin();
            gpb_sub_commit();
            gpb_finish(); // the replay's thread has taken it
            match frame {
                2 => {
                    dm_gfx_ctl_env(c"DM_VK_BISECT".as_ptr(), c"a:b".as_ptr());
                    dm_gfx_ctl_env(c"DM_RES_SCALE".as_ptr(), c"2".as_ptr());
                    assert_eq!(read(), Some(line("start")), "queued only");
                    assert_eq!(dm_gfx_ctl(c"capture 2".as_ptr()), 1);
                }
                3 => {
                    assert_eq!(read(), Some(line("a:b")));
                    dm_gfx_ctl_env(c"DM_VK_BISECT".as_ptr(), c"".as_ptr());
                }
                4 => assert_eq!(read(), None),
                19 => assert_eq!(dm_gfx_ctl(c"stats".as_ptr()), 1),
                _ => {}
            }
        }
        assert_eq!(dm_gfx_ctl(c"no such line".as_ptr()), 0);
        let base = mmap(null_mut(), 1 << 20, 3, 0x22, -1, 0);
        gpb_pool_add(base, 1 << 20);
        gpb_pool_need(base, 1 << 20, c"a test".as_ptr());
        let texels = base.cast::<u32>();
        (0..64 * 64).for_each(|i| texels.add(i).write(0xff00_0000 | (i as u32 * 977)));
        let t = texture(base, [1, 0x25, 0x10, 0, 64, 64, 1, 1, 256, 0]);
        gpb_tex_cpu_written(t);
        let queue = nvn_new_serial();
        let ([at, at_hi], one) = (halves(t), 1f32.to_bits());
        let mut pass = [0; 62];
        pass[..4].copy_from_slice(&[1, 0, at, at_hi]);
        let part = [16, 8, 4, 2];
        let commands = list(&[(8, &pass), (12, &part), (9, &[0, 15, one, 0, 0, one])]);
        gpb_queue_activate(queue);
        gpb_sub_begin();
        gpb_exec(commands.as_ptr());
        gpb_sub_commit();
        gpb_finish();
        let path = std::env::var("SHOT").unwrap();
        assert_eq!(dm_gfx_ctl(line(&format!("screenshot  {path}")).as_ptr()), 1);
        let im = vka_tex_acquire(t.serial);
        assert!(!im.is_null());
        submitted(
            |cmd| vka_ctl_shot_record(cmd, im, 0, 16, 8, 32, 16),
            |fence| vka_ctl_shot_done(fence),
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(300)); // the writer's thread
}

#[test]
fn control_lines_are_taken_at_the_next_frame() {
    let shot = std::env::temp_dir().join(format!("desktop-checks-{}.png", std::process::id()));
    let env = [("SHOT", shot.to_str().unwrap()), ("DM_VK_BISECT", "start")];
    let Some((ok, said)) = alone("control", &env) else {
        return;
    };
    assert!(ok, "{said}");
    for line in [
        "ctl: env DM_VK_BISECT=a:b queued for the next frame (frame 2 now)",
        "ctl: env DM_VK_BISECT=a:b applied at frame 3 (live)",
        "ctl: env DM_RES_SCALE=2 applied at frame 3 (restart only: takes effect at the next start)",
        "ctl: capture of frames 3-4 begins",
        "ctl: capture frame 4: ",
        "ctl: capture done",
        "ctl: stats at frame 20, last 20 frames: ",
        "switches set live: DM_VK_BISECT=(unset) DM_RES_SCALE=2",
        &format!("ctl: screenshot of frame 20, 32x16 → {}", shot.display()),
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    let png = std::fs::read(&shot).unwrap();
    std::fs::remove_file(shot).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        png[16..26],
        [0, 0, 0, 32, 0, 0, 0, 16, 8, 2],
        "32x16, 8 bits, RGB"
    );
}

/// A phone's performance hint calls, which say what they were called with. The lookup takes a while: other threads come meanwhile.
const PHONE: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>
#define S(...) fprintf(stderr, "[phone] " __VA_ARGS__)
static int m;
void *APerformanceHint_getManager(void) { usleep(20000); S("manager\n"); return &m; }
void *APerformanceHint_createSession(void *a, const int32_t *t, size_t n, int64_t d) { S("session %d\n", (int)n); return &m; }
int APerformanceHint_setThreads(void *s, const int32_t *t, size_t n) { S("threads %d\n", (int)n); return 0; }
int APerformanceHint_updateTargetWorkDuration(void *s, int64_t d) { return 0; }
int APerformanceHint_reportActualWorkDuration(void *s, int64_t d) { S("report\n"); return 0; }
"#;

#[test]
#[ignore = "run by the_frames_threads_join_the_hint_session"]
fn hints() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    let go = std::sync::Barrier::new(4);
    let join = || {
        go.wait();
        // SAFETY: no pointers.
        unsafe {
            vka_perf_thread(0);
            vka_perf_thread(0);
        }
        go.wait(); // a thread that ended is dropped from the session
    };
    std::thread::scope(|s| (0..4).for_each(|_| drop(s.spawn(join))));
    let mut b = [0 as c_char; 1024];
    // SAFETY: room for the lines, strings then.
    unsafe {
        assert_eq!(vka_init(), 1);
        for frame in 1..=40 {
            gpb_set_frame(frame);
            gpb_sub_begin();
            gpb_sub_commit();
            vka_perf_frame(1.0 / 60.0);
            let long = frame == 30;
            std::thread::sleep(std::time::Duration::from_millis(if long { 150 } else { 5 }));
            gpb_frame_extra(frame, b.as_mut_ptr(), b.len());
            if long {
                println!("waited: {}", CStr::from_ptr(b.as_ptr()).to_string_lossy());
                std::thread::sleep(std::time::Duration::from_millis(100));
                gpb_gpu_extra(frame, b.as_mut_ptr(), b.len());
                println!("busy: {}", CStr::from_ptr(b.as_ptr()).to_string_lossy());
            }
        }
        gpb_finish();
    }
}

#[test]
fn the_frames_threads_join_the_hint_session() {
    let folder = std::env::temp_dir().join(format!("desktop-checks-{}-phone", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let source = folder.join("phone.c");
    std::fs::write(&source, PHONE).unwrap();
    let mut cc = Command::new("cc");
    cc.args(["-shared", "-fPIC", "-w", "-o"])
        .arg(folder.join("libandroid.so"));
    assert!(cc.arg(&source).status().unwrap().success());
    let env = [
        ("LD_LIBRARY_PATH", folder.to_str().unwrap()),
        ("DM_VK_PACE_LOG", "200"),
        ("DM_LONGFRAME_THREADS", "10"),
    ];
    let said = alone("hints", &env);
    std::fs::remove_dir_all(&folder).unwrap();
    let Some((ok, said)) = said else { return };
    assert!(ok, "{said}");
    // all of them, though they came while the first one looked the calls up
    let joined = ["session 4", "threads 4"].map(|line| said.contains(line));
    assert!(joined.contains(&true), "{said}");
    for line in [
        "[vk] ADPF session: ",
        "[phone] report",
        "[vk] pace up to frame ",
        "[vk] pace cost up to frame ",
        "[vk] pass ends up to frame ",
        "waited: game waited for the replay worker 0.0, replay recording ",
        "busiest threads over ",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
}

#[test]
#[ignore = "run by a_drivers_facts_and_profile"]
fn facts() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    // SAFETY: room for the answers, strings then.
    unsafe {
        for ask in [nxhost_vk_readiness, nxhost_vk_hal_probe] {
            let mut b = vec![0 as c_char; 1 << 16];
            assert_eq!(ask(b.as_mut_ptr(), b.len() as c_int), 0);
            println!("{}", CStr::from_ptr(b.as_ptr()).to_string_lossy());
            assert_eq!(ask(b.as_mut_ptr(), 100), -1, "too few bytes");
            assert_eq!(ask(b.as_mut_ptr(), 63), -1);
            assert_eq!(ask(null_mut(), 100), -1);
        }
    }
}

#[test]
fn a_drivers_facts_and_profile() {
    let Some((ok, said)) = alone("facts", &[]) else {
        return;
    };
    assert!(ok, "{said}");
    for line in [
        "gpu.name=llvmpipe",
        "ext.VK_KHR_push_descriptor=1",
        "ext.complete=1",
        "memory.placedProbe=",
        "driver.id=13",
        "feature.textureCompressionBC=1",
        "queue.graphicsCompute=1",
        "sparse.format.astc8x8=0",
        "  \"format\": \"peanuts-hal-probe/1\",",
        "  \"driver_id\": 13,",
        "      \"BC1_RGBA_UNORM\": {\"sampled\": true,",
        "    \"maxComputeWorkGroupCount\": [65535, 65535, 65535],",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
}

#[test]
#[ignore = "run by the_suites_report"]
fn report() {
    desktop_host::init_runtime();
    desktop_host::keep_rt_symbols();
    let to = CString::new(std::env::var("REPORT").unwrap()).unwrap();
    let filter = CString::new(std::env::var("FILTER").unwrap()).unwrap();
    // SAFETY: strings.
    let failed = unsafe { nxhost_conformance_run(filter.as_ptr(), to.as_ptr(), 0, 1, 0) };
    assert_eq!(failed, 0);
}

/// The report's fields in their order, a row whole, and every quick check passes with decoded BCn.
#[test]
fn the_suites_report() {
    let to = std::env::temp_dir().join(format!("desktop-checks-{}.json", std::process::id()));
    let run = |filter| {
        let env = [
            ("REPORT", to.to_str().unwrap()),
            ("FILTER", filter),
            ("NX_CONF_BATTERY_PCT", "77"),
            ("NX_CONF_REFRESH_HZ", "119.88"),
        ];
        let (ok, said) = alone("report", &env)?;
        assert!(ok, "{filter}: {said}");
        let report = std::fs::read_to_string(&to).unwrap();
        std::fs::remove_file(&to).unwrap();
        Some(report)
    };
    let Some(report) = run("rg.") else { return };
    let mut at = 0;
    for next in [
        "{\n  \"format\": \"peanuts-conformance/2\",\n  \"app_version\": ",
        "  \"filter\": \"rg.\",\n  \"platform\": \"android\",\n  \"arch\": \"x86_64\",\n  \"vulkan_impl\": ",
        "  \"device\": {\n    \"model\": ",
        "    \"driver_id\": 13,\n    \"selected_backend\": \"GenericFallback\",\n    \"memory_strategy\": ",
        "    \"battery_pct\": 77,\n    \"charging\": false,\n    \"refresh_hz\": 119.88\n  },\n",
        "    \"force_shadow\": false,\n    \"force_bcn_fallback\": true,\n    \"force_no_null_desc\": false,\n    \"bcn_fallback_active\": true\n  },\n  \"driver_profile\": {\n  \"format\": \"peanuts-hal-probe/1\",",
        "\n}\n,\n  \"summary\": {\n    \"passed\": 1,\n",
        "  \"perf_micro_soak\": null,\n  \"results\": [\n    {\"id\": \"rg.coalesce\", \"version\": 1, \"category\": \"rendergraph\", \"status\": \"PASS",
        "\"detail\": \"4 draws + 3 barriers -> rp=1 bar_full=",
        ", \"rp_delta\": 1, \"bar_full_delta\": ",
        ", \"metrics\": {\"rp_delta\": 1, \"bar_full_delta\": ",
        ", \"bar_keep_on\": 1, \"pixel_ok\": 1}}\n  ]\n}\n",
    ] {
        let found = report[at..].find(next);
        at += found.unwrap_or_else(|| panic!("{next}: {report}")) + next.len();
    }
    assert_eq!(at, report.len());
    for filter in ["hal.a", "mem.a", "tex.", "gfx.", "queue.", "buf.", "pipe."] {
        run(filter);
    }
}
