// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The conformance suite ([`nxhost_vk_conformance`]): checks of the replay and its device on their own, with no game's data. They run
//! one after the other and give a report as JSON, `peanuts-conformance/2`, with the driver's profile and the phone's memory and heat
//! in it, and nothing that says whose phone it is (`peanuts-docs/development/core/conformance.md`).
//!
//! `tests/conformance/scenarios.toml` has each check's limits once more, for the reports that are judged off the phone.

mod draws;
mod frame_generation;
mod hal;
mod memory;
mod passes;
mod scene;
mod textures;

use super::super::cfmt::cut;
use super::super::conf_memory::*;
use super::super::conf_power::*;
use super::super::conformance::{arch, number as json_number, text as json_text};
use super::replay::*;
use super::{json, phone, readiness, red, say, text, written};
use frame_generation::device_loss_asked;
use rt_config::log::Hex;
use std::ffi::{CStr, OsString, c_char, c_int, c_void};
use std::fmt::{Display, Write};
use std::os::unix::ffi::OsStrExt;
use std::sync::Mutex;

unsafe extern "C" {
    // vka_dev.c
    safe fn vka_ok() -> c_int;
    // vka_hal.c
    safe fn vka_hal_bcn_mask() -> u8;
    safe fn vka_hal_bcn_fallback() -> c_int;
    safe fn vka_hal_bcn_needs_fallback(format: c_int) -> c_int;
    safe fn vka_hal_mem_name() -> *const c_char;
    safe fn vka_hal_backend_name() -> *const c_char;
    safe fn vka_hal_vulkan_impl(driver: c_int) -> *const c_char;
    safe fn vka_hal_reapply_overrides(force_shadow: c_int, force_bcn_fallback: c_int);
    // the host's plat
    fn plat_build_commit(out: *mut c_char, n: usize);
    fn plat_device_model(out: *mut c_char, n: usize);
}

const VK_RGBA8: i32 = 37;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Status {
    Pass,
    Fail,
    Skip,
    /// It passed on a path that stands in for one the device lacks.
    PassFallback,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::PassFallback => "PASS-FALLBACK",
            Status::Skip => "SKIP",
            Status::Fail => "FAIL",
        }
    }
}

/// `perf_micro_soak`.
struct Perf {
    fps: f64,
    cpu_ms: f64,
    gpu_ms: f64,
    watts: f64,
    heat: f64,
    resident: f64,
}

/// What a check found.
#[derive(Default)]
struct Outcome {
    /// The path it took; empty: by the memory the replay uses.
    path: String,
    /// A path the runner forced, not the device.
    simulated: bool,
    detail: String,
    /// The names and values of `metrics`, in their order there.
    metrics: Vec<(&'static str, String)>,
    /// Render passes, full, scoped and kept barriers.
    passes: Option<[u64; 4]>,
    perf: Option<Perf>,
}

impl Outcome {
    fn number(&mut self, name: &'static str, value: impl Display) {
        self.metrics.push((name, value.to_string()));
    }
    fn flag(&mut self, name: &'static str, on: bool) {
        self.number(name, c_int::from(on));
    }
    fn decimal(&mut self, name: &'static str, value: f64, digits: usize) {
        self.metrics.push((name, format!("{value:.digits$}")));
    }
}

/// What the checks share: what the runner forces, and the driver's profile, taken before the replay starts.
struct Suite {
    force_shadow: bool,
    force_bcn_fallback: bool,
    force_no_null_desc: bool,
    profile: (String, c_int),
}

struct Scenario {
    id: &'static str,
    category: &'static str,
    run: fn(&mut Suite, &mut Outcome) -> Status,
    /// The replay runs before it (`vka_init`).
    replay: bool,
}

const fn scenario(
    id: &'static str,
    category: &'static str,
    run: fn(&mut Suite, &mut Outcome) -> Status,
) -> Scenario {
    Scenario {
        id,
        category,
        run,
        replay: true,
    }
}

/// Each check's version is 1.
const SCENARIOS: [Scenario; 19] = [
    // Vulkan HAL capabilities, backend selection, memory strategy, formats, subgroups, limits
    Scenario {
        replay: false,
        ..scenario("hal.probe", "hal", hal::probe)
    },
    // the HAL's device tier, its mask of BCn formats, and the hysteresis of heat and memory
    scenario("hal.adaptive", "hal", hal::adaptive),
    // a guest pool that is placed, an exported alias or mapped: CPU and GPU see each other's writes
    scenario("mem.alias", "memory", memory::alias),
    // 10,000 pools and textures made and gone: resident and placed memory
    scenario("mem.leak_10k", "memory", memory::leak),
    // RGBA8 uploaded, drawn and read back exactly; what there is of BC1 to BC7, and a BC1 draw
    scenario("tex.rgba_bcn", "textures", textures::rgba_and_bcn),
    // buffer to texture copies of BC1 and BC3 blocks: row stride, sub-region, mip clamp, GPU-written sources
    scenario("tex.bcn_copy", "textures", textures::bcn_copies),
    // targets made, cleared and gone at once, over the same memory
    scenario("tex.rt_linger", "textures", textures::targets_come_and_go),
    // four draws and three barriers in one render pass
    scenario("rg.coalesce", "rendergraph", passes::coalesce),
    // a thousand draws a frame for some seconds: frame time, resident memory, heat
    scenario("perf.soak", "perf", passes::soak),
    // LSFG's chain on dummy descriptors, its slabs, its pipeline cache, and 22 chains
    Scenario {
        replay: false, // (it asks first whether LSFG is in this build)
        ..scenario("fg.chain_smoke", "perf", frame_generation::smoke)
    },
    // a full and a scissored clear, a texel read from each
    scenario("gfx.clear.readback", "textures", textures::clears),
    // one draw fills the 32 planes of a colour table: its vertex shader selects the layer it draws into
    scenario("tex.layers", "textures", draws::layers),
    // waits between queues: consumers submitted before their producers, the CPU as producer, and none
    scenario("queue.waits", "queues", memory::queue_waits),
    // buffer clears of 11 sizes at 12 places: every word arrives and none beside it changes
    scenario("buf.fill", "memory", memory::buffer_fills),
    // passes into one R11G11B10F, RGBA32F or RG8 image without a depth buffer, every texel
    scenario("tex.lone_rt", "textures", draws::lone_target),
    // the same triangles from two vertex shaders, the second time where the depth is EQUAL
    scenario("gfx.depth_equal", "pipelines", draws::equal_depth),
    // an injected stall in each kind of blocking call is named in its dump, in time
    scenario("hal.watchdog", "hal", hal::watchdog),
    // one BC3 target drawn once through its RGBA32UI shadow with a cold pipeline, every block
    scenario("pipe.bake_once", "pipelines", draws::bake_once),
    // a GPU-copied BC5 texture held as ASTC keeps both channels when a 2x2 copy makes it uncompressed
    scenario("tex.bc5_keep", "textures", draws::kept_bc5),
];

/// Whether the replay runs.
fn ready(out: &mut Outcome) -> bool {
    if vka_init() != 0 {
        return true;
    }
    out.detail = "vka_init() unavailable on this Vulkan tier/driver".into();
    false
}

fn monotonic() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for the answer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

fn page() -> i64 {
    // SAFETY: a number of the system.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) }
}

/// The process's resident memory, in MiB.
fn resident() -> f64 {
    pn_vkb_conf_resident(page())
}

/// What a buffer of `size` bytes keeps of a text.
fn cut_to(mut s: String, size: usize) -> String {
    cut(&mut s, size);
    s
}

fn env(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

fn env_text(key: &str) -> Option<String> {
    env(key).map(|v| v.to_string_lossy().into_owned())
}

/// A variable's number as C's `strtod` reads it, `none` where there is none at its start.
fn env_number(key: &str, none: f64) -> f64 {
    let value = env(key).and_then(|v| std::ffi::CString::new(v.as_bytes()).ok());
    value.map_or(none, |v| {
        let mut end = std::ptr::null_mut();
        // SAFETY: a string.
        let number = unsafe { libc::strtod(v.as_ptr(), &mut end) };
        if end.cast_const() == v.as_ptr() || !number.is_finite() {
            none
        } else {
            number
        }
    })
}

/// A whole number, as `strtol` reads it.
fn env_whole(key: &str, none: i64) -> i64 {
    let value = env(key).and_then(|v| std::ffi::CString::new(v.as_bytes()).ok());
    value.map_or(none, |v| {
        let mut end = std::ptr::null_mut();
        // SAFETY: a string.
        let number = unsafe { libc::strtol(v.as_ptr(), &mut end, 10) };
        if end.cast_const() == v.as_ptr() {
            none
        } else {
            number
        }
    })
}

fn memory_name() -> String {
    // SAFETY: a name that stays.
    unsafe { text(vka_hal_mem_name()) }
}

struct Ran {
    scenario: &'static Scenario,
    status: Status,
    ms: f64,
    peak_mb: f64,
    available_mb: i64,
    out: Outcome,
}

impl Suite {
    fn run(&mut self, scenario: &'static Scenario) -> Ran {
        let (before, start) = (resident(), monotonic());
        let mut out = Outcome::default();
        let raw = if scenario.replay && !ready(&mut out) {
            Status::Skip
        } else {
            (scenario.run)(self, &mut out)
        };
        let ms = (monotonic() - start) as f64 / 1e6;
        let peak_mb = pn_vkb_conf_rss_peak(page()).max(before.max(resident()));
        cut(&mut out.detail, 256);
        if out.path.is_empty() {
            let (path, simulated) = self.path_of(scenario.id);
            (out.path, out.simulated) = (path.into(), simulated);
        }
        let fallback = ["shadow", "bcn_transcode", "dummy_desc"].contains(&&out.path[..]);
        let status = match raw {
            Status::Pass if fallback => Status::PassFallback,
            other => other,
        };
        Ran {
            scenario,
            status,
            ms,
            peak_mb,
            available_mb: pn_vkb_conf_meminfo().available,
            out,
        }
    }

    /// The path of a check that did not say, and whether the runner forced it.
    fn path_of(&self, id: &str) -> (&'static str, bool) {
        match id {
            "hal.probe" => ("native", false),
            "tex.rgba_bcn" => {
                let fallback =
                    self.force_bcn_fallback || (vka_ok() != 0 && vka_hal_bcn_fallback() != 0);
                let path = if fallback { "bcn_transcode" } else { "native" };
                (path, self.force_bcn_fallback || self.force_shadow)
            }
            "fg.chain_smoke" => {
                let dummies = self.force_no_null_desc || vka_replay_device().null_descriptors == 0;
                let path = if dummies { "dummy_desc" } else { "native" };
                (path, self.force_no_null_desc)
            }
            _ => {
                let memory = if vka_ok() != 0 {
                    memory_name()
                } else {
                    String::new()
                };
                match &memory[..] {
                    _ if self.force_shadow => ("shadow", true),
                    "ShadowBufferPool" => ("shadow", false),
                    "PlacedMap" => ("placed", false),
                    "ExportedAlias" => ("aliased", false),
                    _ => ("native", false),
                }
            }
        }
    }
}

/// The phone as it is before the checks.
struct Phone {
    memory: PnVkbConfMemInfo,
    memory_class: i64,
    large_memory_class: i64,
    low_ram: bool,
    heat: String,
    battery: c_int,
    charging: bool,
    refresh_hz: f64,
    chip: String,
}

impl Phone {
    /// What the app tells of it (`NX_CONF_*`), and the system.
    fn now() -> Self {
        let chip = || Some(phone().0).filter(|chip| !chip.is_empty());
        let unknown = || "unknown".into();
        Phone {
            memory: pn_vkb_conf_meminfo(),
            memory_class: env_whole("NX_CONF_MEMORY_CLASS_MB", -1),
            large_memory_class: env_whole("NX_CONF_LARGE_MEMORY_CLASS_MB", -1),
            low_ram: env_whole("NX_CONF_LOW_RAM_DEVICE", 0) as c_int != 0,
            heat: cut_to(
                env_text("NX_CONF_THERMAL_STATUS").unwrap_or_else(unknown),
                32,
            ),
            battery: pn_vkb_conf_battery_pct(env_whole("NX_CONF_BATTERY_PCT", -999)),
            charging: pn_vkb_conf_charging(env_whole("NX_CONF_CHARGING", -1)),
            refresh_hz: env_number("NX_CONF_REFRESH_HZ", 0.0),
            chip: cut_to(
                env_text("NX_CONF_SOC")
                    .or_else(chip)
                    .unwrap_or_else(unknown),
                64,
            ),
        }
    }
}

macro_rules! line {
    ($to:expr, $($arg:tt)*) => {{ let _ = writeln!($to, $($arg)*); }};
}

/// How many passed, those that passed on a fallback, how many failed and were skipped.
fn counted(ran: &[Ran]) -> [usize; 4] {
    let of = |status| ran.iter().filter(|r| r.status == status).count();
    let fallback = of(Status::PassFallback);
    [
        of(Status::Pass) + fallback,
        fallback,
        of(Status::Fail),
        of(Status::Skip),
    ]
}

impl Suite {
    fn report(&self, filter: &str, phone: &Phone, ran: &[Ran], seconds: f64) -> String {
        let profile = &self.profile.0;
        let said = |key, size| cut_to(json_text(profile, key).unwrap_or_default(), size);
        let up = vka_ok() != 0;
        let (mut backend, mut memory) = (said("selected_backend", 64), said("memory_strategy", 64));
        if up {
            // SAFETY: a name that stays.
            (backend, memory) = (unsafe { text(vka_hal_backend_name()) }, memory_name());
        } else if self.force_shadow {
            memory = "ShadowBufferPool".into();
        }
        let driver = json_number(profile, "driver_id").unwrap_or(0);
        let unknown = || "unknown".to_owned();
        let version = env_text("DM_APP_VERSION").or_else(|| env_text("NX_APP_VERSION"));
        // SAFETY: room for each.
        let (commit, model) = unsafe {
            (
                written(64, |to, n| plat_build_commit(to, n)),
                written(128, |to, n| plat_device_model(to, n)),
            )
        };
        let commit = Some(commit).filter(|c| !c.is_empty());
        let commit = commit.or_else(|| env_text("NX_COMMIT").map(|c| cut_to(c, 64)));
        // SAFETY: a name that stays.
        let vulkan = unsafe { text(vka_hal_vulkan_impl(driver)) };
        let mut o = String::new();
        line!(o, "{{\n  \"format\": \"peanuts-conformance/2\",");
        line!(
            o,
            "  \"app_version\": {},",
            json(&version.unwrap_or_else(unknown))
        );
        line!(
            o,
            "  \"commit\": {},",
            json(&commit.unwrap_or_else(unknown))
        );
        line!(
            o,
            "  \"filter\": {},\n  \"platform\": \"android\",",
            json(filter)
        );
        line!(
            o,
            "  \"arch\": {},\n  \"vulkan_impl\": {},",
            json(arch()),
            json(&vulkan)
        );
        line!(o, "  \"device\": {{\n    \"model\": {},", json(&model));
        line!(o, "    \"soc\": {},", json(&phone.chip));
        line!(o, "    \"android_api\": {},", super::phone().1);
        line!(o, "    \"gpu_vendor\": {},", json(&said("vendor_id", 32)));
        line!(o, "    \"gpu_renderer\": {},", json(&said("gpu_name", 128)));
        line!(
            o,
            "    \"driver_name\": {},",
            json(&said("driver_name", 128))
        );
        line!(
            o,
            "    \"driver_version\": {},",
            json(&said("driver_version", 32))
        );
        line!(o, "    \"driver_id\": {driver},");
        line!(o, "    \"selected_backend\": {},", json(&backend));
        line!(o, "    \"memory_strategy\": {},", json(&memory));
        line!(o, "    \"ram_total_mb\": {},", phone.memory.total);
        line!(
            o,
            "    \"ram_available_start_mb\": {},",
            phone.memory.available
        );
        line!(o, "    \"swap_total_mb\": {},", phone.memory.swap);
        line!(o, "    \"memory_class_mb\": {},", phone.memory_class);
        line!(
            o,
            "    \"large_memory_class_mb\": {},",
            phone.large_memory_class
        );
        line!(o, "    \"low_ram_device\": {},", phone.low_ram);
        line!(o, "    \"thermal_status_start\": {},", json(&phone.heat));
        line!(o, "    \"battery_pct\": {},", phone.battery);
        line!(o, "    \"charging\": {},", phone.charging);
        line!(o, "    \"refresh_hz\": {:.2}\n  }},", phone.refresh_hz);
        line!(
            o,
            "  \"simulation\": {{\n    \"force_shadow\": {},",
            self.force_shadow
        );
        line!(
            o,
            "    \"force_bcn_fallback\": {},",
            self.force_bcn_fallback
        );
        line!(
            o,
            "    \"force_no_null_desc\": {},",
            self.force_no_null_desc
        );
        let decoded = up && vka_hal_bcn_fallback() != 0;
        line!(o, "    \"bcn_fallback_active\": {decoded}\n  }},");
        let profile = if self.profile.1 >= 0 && profile.starts_with('{') {
            profile
        } else {
            "{}"
        };
        line!(
            o,
            "  \"driver_profile\": {},",
            with_strategy(profile, &memory)
        );
        let [passed, fallback, failed, skipped] = counted(ran);
        line!(o, "  \"summary\": {{\n    \"passed\": {passed},");
        line!(
            o,
            "    \"passed_fallback\": {fallback},\n    \"failed\": {failed},"
        );
        line!(
            o,
            "    \"skipped\": {skipped},\n    \"duration_sec\": {seconds:.3}\n  }},"
        );
        match ran.iter().rev().find_map(|r| r.out.perf.as_ref()) {
            Some(p) => {
                line!(
                    o,
                    "  \"perf_micro_soak\": {{\n    \"fps_avg\": {:.2},",
                    p.fps
                );
                line!(o, "    \"cpu_frame_ms\": {:.3},", p.cpu_ms);
                line!(o, "    \"gpu_frame_ms\": {:.3},", p.gpu_ms);
                line!(o, "    \"power_w_avg\": {:.3},", p.watts);
                line!(o, "    \"temp_delta_c\": {:.2},", p.heat);
                line!(o, "    \"rss_delta_mb\": {:.3}\n  }},", p.resident);
            }
            None => line!(o, "  \"perf_micro_soak\": null,"),
        }
        let results: Vec<_> = ran.iter().map(Ran::row).collect();
        line!(o, "  \"results\": [\n{}\n  ]\n}}", results.join(",\n"));
        o
    }
}

/// The driver's profile with the memory strategy in use, which the replay chose after it was made.
fn with_strategy(profile: &str, memory: &str) -> String {
    const KEY: &str = "\n  \"memory_strategy\": \"";
    let Some(at) = profile.find(KEY).filter(|_| !memory.is_empty()) else {
        return profile.into();
    };
    let start = at + KEY.len();
    let (mut end, bytes) = (start, profile.as_bytes());
    while end < bytes.len() && bytes[end] != b'"' {
        end += if bytes[end] == b'\\' { 2 } else { 1 };
    }
    if end >= bytes.len() {
        return profile.into();
    }
    format!(
        "{}{}{}",
        &profile[..start - 1],
        json(memory),
        &profile[end + 1..]
    )
}

impl Ran {
    fn row(&self) -> String {
        let (s, out) = (self.scenario, &self.out);
        let mut o = format!(
            "    {{\"id\": {}, \"version\": 1, \"category\": {}, \"status\": \"{}\", \"path\": {}, \"simulated\": {}, \"ms\": {:.2}, \"rss_peak_mb\": {:.2}, \"mem_available_end_mb\": {}, \"detail\": {}",
            json(s.id),
            json(s.category),
            self.status.name(),
            json(&out.path),
            out.simulated,
            self.ms,
            self.peak_mb,
            self.available_mb,
            json(&out.detail)
        );
        if let Some([passes, full, scoped, kept]) = out.passes {
            let _ = write!(
                o,
                ", \"rp_delta\": {passes}, \"bar_full_delta\": {full}, \"bar_scoped_delta\": {scoped}, \"bar_kept_delta\": {kept}"
            );
        }
        let metric = |(name, value): &(&str, String)| format!("\"{name}\": {value}");
        let metrics: Vec<_> = out.metrics.iter().map(metric).collect();
        let _ = write!(o, ", \"metrics\": {{{}}}}}", metrics.join(", "));
        o
    }
}

/// The checks whose names start with `filter` (all: empty), and the report to a file, or to the standard output without one: how many
/// failed, -1 = there is no report.
fn run_suite(mut suite: Suite, filter: &str, to: Option<&CStr>) -> c_int {
    const ROOM: usize = 262_144;
    let start = monotonic();
    // first of all, so Vulkan 1.1 and 1.2 devices and those without placed maps give their driver's profile too
    suite.profile = readiness::hal_probe(131_072);
    let phone = Phone::now();
    let mut ran = vec![];
    for scenario in SCENARIOS.iter().filter(|s| s.id.starts_with(filter)) {
        let r = suite.run(scenario);
        say!(
            "conformance: {:<14} {:<13} path={} sim={} ({:.1} ms) {}",
            scenario.id,
            r.status.name(),
            r.out.path,
            c_int::from(r.out.simulated),
            r.ms,
            r.out.detail
        );
        ran.push(r);
    }
    let seconds = (monotonic() - start) as f64 / 1e9;
    let report = suite.report(filter, &phone, &ran, seconds);
    if report.len() >= ROOM {
        red!("conformance: JSON report truncated (capacity {ROOM})");
        return -1;
    }
    match to {
        Some(path) => {
            let shown = path.to_string_lossy();
            let Ok(mut file) = std::fs::File::create(super::png::path(path)) else {
                red!("conformance: cannot write report {shown}");
                return -1;
            };
            if std::io::Write::write_all(&mut file, report.as_bytes()).is_err() {
                red!("conformance: failed writing report {shown}");
                return -1;
            }
            say!(
                "conformance: wrote report to {shown} ({} bytes)",
                report.len()
            );
        }
        None => {
            let mut out = std::io::stdout().lock();
            let _ = std::io::Write::write_all(&mut out, report.as_bytes());
            let _ = std::io::Write::flush(&mut out);
        }
    }
    let [passed, _, failed, skipped] = counted(&ran);
    say!(
        "conformance: summary passed={passed} failed={failed} skipped={skipped} duration={seconds:.2}s"
    );
    failed as c_int
}

/// What the runner forces: the shadow pool, decoded BCn, dummy descriptors.
static FORCED: Mutex<[bool; 3]> = Mutex::new([false; 3]);

/// The checks on a window, null for none. `filter` is the start of their names, `json_out` the report's file; both may be null.
///
/// # Safety
///
/// Strings or null, and an `ANativeWindow` or null.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_vk_conformance(
    window: *mut c_void,
    filter: *const c_char,
    json_out: *const c_char,
) -> c_int {
    let [force_shadow, force_bcn_fallback, force_no_null_desc] = *super::lock(&FORCED);
    let suite = Suite {
        force_shadow,
        force_bcn_fallback,
        force_no_null_desc,
        profile: Default::default(),
    };
    // SAFETY: the caller's.
    unsafe {
        if !window.is_null() {
            nxhost_set_window(window);
        }
        let to = (!json_out.is_null()).then(|| CStr::from_ptr(json_out));
        run_suite(suite, &text(filter), to.filter(|path| !path.is_empty()))
    }
}

/// The same without a window, with what `nxconformance` and the app force; their switches are set for the replay to read.
///
/// # Safety
///
/// Strings or null.
#[unsafe(no_mangle)]
unsafe extern "C" fn nxhost_conformance_run(
    filter: *const c_char,
    json_out: *const c_char,
    force_shadow: c_int,
    force_bcn_fallback: c_int,
    force_no_null_desc: c_int,
) -> c_int {
    let forced = [force_shadow, force_bcn_fallback, force_no_null_desc].map(|on| on != 0);
    *super::lock(&FORCED) = forced;
    for (key, on) in [
        "DM_VK_FORCE_SHADOW",
        "DM_VK_FORCE_BCN_FALLBACK",
        "DM_VK_FORCE_NO_NULL_DESC",
    ]
    .into_iter()
    .zip(forced)
    {
        // SAFETY: before the checks start; the replay reads them when it does.
        unsafe { std::env::set_var(key, if on { "1" } else { "0" }) };
    }
    if vka_ok() != 0 {
        vka_hal_reapply_overrides(forced[0].into(), forced[1].into());
    }
    frame_generation::force_dummies(forced[2]);
    // SAFETY: the caller's.
    unsafe { nxhost_vk_conformance(std::ptr::null_mut(), filter, json_out) }
}
