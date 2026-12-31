// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_NVN_CAPTURE` on the replay: the GPU work (waiting for it, reading an image back), the file, the picture's PNG, and what
//! [`super::super::capture`] asks the replay's tables for. Which frame is captured, what goes into the file and in which order
//! are its rules. The replayer (`nxhost_replay`) uses the image copies, the digest and the interface hash too.

use super::super::capture::*;
use super::replay::*;
use super::vk::*;
use super::{library_chains, png, text};
use crate::memory::vk::SubmitInfo;
use crate::pipeline::shaders::PnVkbProgramShaders;
use rt_config::PnConfigStrId;
use rt_config::log::log;
use rt_ir::IR_SCHEMA_VERSION;
use rt_ir::objects::{PnNvnProgram, PnNvnTexture};
use rt_pso::module::library::Entry;
use rt_texture::image::PnTexImg;
use rt_texture::sampler::PnTexSampler;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::Write;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

const FILE: &CStr = c"capture.rs";
/// The header's `iface`: what [`interfaces`] hashes (the former Mac host's was 2).
pub const INTERFACE: i32 = 101;

// ---------- One-off GPU work ----------

/// The pool and the command buffer of the work outside the submissions, 0 = not made.
struct OneOff {
    pool: u64,
    cmd: usize,
}
static ONE_OFF: Mutex<OneOff> = Mutex::new(OneOff { pool: 0, cmd: 0 });

/// A command buffer that is being recorded, until it is run: one at a time.
pub struct Commands {
    pub cmd: Handle,
    one: MutexGuard<'static, OneOff>,
}

impl Commands {
    /// `None` = no device or no command buffer.
    pub fn begin() -> Option<Self> {
        if vka_init() == 0 {
            return None;
        }
        let d = vka_replay_device();
        let mut one = ONE_OFF.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the device, complete descriptions, and a command buffer that is not in use: `run` waited for it or gave it up.
        unsafe {
            if one.pool == 0 {
                let info = CommandPoolInfo {
                    flags: 2, // its command buffers are reset one by one
                    family: d.family,
                    ..Default::default()
                };
                let mut pool = 0;
                if vkCreateCommandPool(d.device, &info, null(), &mut pool) != 0 {
                    return None;
                }
                let info = CommandBufferInfo {
                    pool,
                    count: 1,
                    ..Default::default()
                };
                let mut cmd = null_mut();
                if vkAllocateCommandBuffers(d.device, &info, &mut cmd) != 0 {
                    return None;
                }
                (one.pool, one.cmd) = (pool, cmd.expose_provenance());
            }
            let cmd = std::ptr::with_exposed_provenance_mut(one.cmd);
            vkResetCommandBuffer(cmd, 0);
            let info = BeginInfo {
                flags: ONE_TIME_SUBMIT,
                ..Default::default()
            };
            vkBeginCommandBuffer(cmd, &info);
            barrier(cmd, FILE, line!()); // after everything submitted before it
            Some(Commands { cmd, one })
        }
    }

    /// Submits it and waits for it, no longer than the replay waits before it calls the GPU hung (`DM_VK_HANG_S`): whether it is
    /// done. When it is not, the GPU may still get to it: the buffers it uses must be given up ([`HostBuffer::give_up`]).
    /// The image is not held: a run that goes on after a hang (`DM_VK_HANG_EXIT=0`) can still drop it.
    pub fn run(mut self) -> bool {
        let d = vka_replay_device();
        let mut done = false;
        // SAFETY: the command buffer `begin` started; the queue is used under its lock.
        unsafe {
            barrier(self.cmd, FILE, line!());
            to_host(self.cmd, STAGE_ALL, ACCESS_MEMORY_WRITE);
            let mut fence = 0;
            if vkEndCommandBuffer(self.cmd) == 0
                && vkCreateFence(d.device, &FenceInfo::default(), null(), &mut fence) == 0
            {
                let info = SubmitInfo::new(0, null(), null(), 1, &self.cmd, 0, null());
                let r = on_queue(|| vkQueueSubmit(d.queue, 1, &info, fence));
                let limit = vka_hang_ns();
                done = r == 0 && vkWaitForFences(d.device, 1, &fence, 1, limit) == 0;
                if !done {
                    log(format_args!(
                        "[RED] vk: capture / replay copy: submit {r}, fence not reached in {} s",
                        limit as f64 / 1e9
                    ));
                }
                if done || r != 0 {
                    vkDestroyFence(d.device, fence, null());
                } else {
                    // the GPU may still use the fence and the command buffer: left alone, the next work gets its own
                    *self.one = OneOff { pool: 0, cmd: 0 };
                }
            }
        }
        done
    }
}

/// Host-visible, coherent memory in a buffer of its own.
pub struct HostBuffer {
    pub buffer: u64,
    memory: u64,
    pub bytes: *mut u8,
}

impl HostBuffer {
    pub fn new(size: u64) -> Option<Self> {
        let size = if size == 0 { 16 } else { size };
        Self::with_usage(size, BUFFER_TRANSFER_SRC | BUFFER_TRANSFER_DST)
    }

    pub fn with_usage(size: u64, usage: u32) -> Option<Self> {
        let d = vka_replay_device().device;
        let mut b = HostBuffer {
            buffer: 0,
            memory: 0,
            bytes: null_mut(),
        };
        let info = BufferInfo {
            size,
            usage,
            ..Default::default()
        };
        // SAFETY: complete descriptions; what is made of it goes with `b`.
        unsafe {
            if vkCreateBuffer(d, &info, null(), &mut b.buffer) != 0 {
                b.buffer = 0;
                return None;
            }
            let mut needs = MemoryRequirements::default();
            vkGetBufferMemoryRequirements(d, b.buffer, &mut needs);
            let mut kind = vka_mem_type(needs.types, HOST_MEMORY | MEMORY_HOST_CACHED, 0);
            if kind == u32::MAX {
                kind = vka_mem_type(needs.types, HOST_MEMORY, 0);
            }
            let info = AllocateInfo {
                size: needs.size,
                memory_type: kind,
                ..Default::default()
            };
            let mut at = null_mut();
            if kind == u32::MAX || vkAllocateMemory(d, &info, null(), &mut b.memory) != 0 {
                b.memory = 0;
                return None;
            }
            if vkBindBufferMemory(d, b.buffer, b.memory, 0) != 0
                || vkMapMemory(d, b.memory, 0, !0, 0, &mut at) != 0
            {
                return None;
            }
            b.bytes = at.cast();
        }
        Some(b)
    }

    /// Never freed: work that uses it did not end in time, and the GPU may still get to it.
    pub fn give_up(self) {
        std::mem::forget(self);
    }
}

impl Drop for HostBuffer {
    fn drop(&mut self) {
        let d = vka_replay_device().device;
        // SAFETY: its own, and nothing in flight uses it.
        unsafe {
            if self.buffer != 0 {
                vkDestroyBuffer(d, self.buffer, null());
            }
            if self.memory != 0 {
                vkFreeMemory(d, self.memory, null());
            }
        }
    }
}

// ---------- Image contents ----------

/// The subresources of an image as a capture has them (plane 0 colour or depth, 1 stencil, rows packed), and the bytes in all;
/// none = not readable (multisampled, a format without a known block size).
pub fn subresources(im: &PnTexImg) -> (Vec<PnVkbCapSub>, u64) {
    let mut total = 0;
    // SAFETY: an image, and room for as many as the first call says.
    unsafe {
        let n = pn_vkb_cap_subs(im, null_mut(), 0, &mut total);
        let mut subs = vec![PnVkbCapSub::default(); n as usize];
        if n != 0 {
            pn_vkb_cap_subs(im, subs.as_mut_ptr(), n, &mut total);
        }
        (subs, total)
    }
}

/// The staging memory's place of what follows a subresource.
fn padded(bytes: u64) -> u64 {
    (bytes + 15) & !15
}

/// Bytes of staging memory for copies of these.
pub fn staging_bytes(subs: &[PnVkbCapSub]) -> u64 {
    // SAFETY: the list and its length.
    unsafe { pn_vkb_cap_staging_bytes(subs.as_ptr(), subs.len() as u32) }
}

/// Records copies between an image, in the general layout, and a buffer, each subresource at a 16-byte aligned offset.
///
/// # Safety
///
/// `cmd` is being recorded, `im` is a live image, `buffer` has [`staging_bytes`].
pub unsafe fn copy_image(
    cmd: Handle,
    im: *mut PnTexImg,
    subs: &[PnVkbCapSub],
    buffer: u64,
    to_image: bool,
) {
    let mut at = 0;
    let copies: Vec<BufferImageCopy> = subs
        .iter()
        .map(|s| {
            let copy = BufferImageCopy {
                buffer_offset: at,
                // SAFETY: the caller's image.
                aspect: unsafe { pn_vkb_cap_aspect(im, s.plane) },
                level: s.level,
                layer: s.slice,
                layers: 1,
                extent: [s.w, s.h, s.d],
                ..Default::default()
            };
            at += padded(s.bytes);
            copy
        })
        .collect();
    let (n, list) = (copies.len() as u32, copies.as_ptr());
    // SAFETY: the caller's.
    unsafe {
        if to_image {
            vka_tex_own(im, cmd); // (a zero-shared image gets memory of its own first)
        }
        barrier(cmd, FILE, line!());
        let image = (*im).img.expose_provenance() as u64;
        if to_image {
            vkCmdCopyBufferToImage(cmd, buffer, image, LAYOUT_GENERAL, n, list);
        } else {
            vkCmdCopyImageToBuffer(cmd, image, LAYOUT_GENERAL, buffer, n, list);
        }
        barrier(cmd, FILE, line!());
    }
}

/// Level 0, layer 0, plane 0 of a live image, rows packed; `None` = not readable.
///
/// # Safety
///
/// `im` is held.
pub unsafe fn level_0(im: *mut PnTexImg) -> Option<Vec<u8>> {
    // SAFETY: the caller's image; the buffer has the subresource once its copy is done.
    unsafe {
        let (subs, _) = subresources(&*im);
        let first = subs.first().filter(|_| (*im).inited != 0)?;
        let staging = HostBuffer::new(first.bytes)?;
        let commands = Commands::begin()?;
        copy_image(
            commands.cmd,
            im,
            std::slice::from_ref(first),
            staging.buffer,
            false,
        );
        if !commands.run() {
            staging.give_up();
            return None;
        }
        Some(std::slice::from_raw_parts(staging.bytes, first.bytes as usize).to_vec())
    }
}

/// A PNG (8-bit RGBA) of rows packed in a common colour format; false = a format it cannot show, or not written. `flip`: the
/// bottom row first (a lower-left origin).
pub fn picture(path: &CStr, pixels: &[u8], size: [u32; 2], format: i32, flip: bool) -> bool {
    let [w, h] = size;
    let mut rows = vec![0; (w as usize * 4 + 1) * h as usize];
    // SAFETY: the image's rows, and room for as many of four bytes a pixel and one before each.
    let shown =
        unsafe { pn_vkb_cap_picture(pixels.as_ptr(), w, h, format, flip, rows.as_mut_ptr()) };
    shown && png::rgba(png::path(path), &rows, size)
}

/// Reads a texture as the capture and the replayer take a presented one: its level 0 without gaps, and what the file says of it.
/// Writes `png` when it names one.
///
/// # Safety
///
/// `t` is null or a texture.
pub unsafe fn digest(
    t: *const PnNvnTexture,
    png: Option<&CStr>,
    flip: bool,
) -> Option<(PnVkbCapPresent, Vec<u8>)> {
    gpb_finish();
    // SAFETY: the caller's texture; the image is held meanwhile.
    unsafe {
        let serial = t.as_ref().map_or(0, |t| t.serial);
        let im = if serial != 0 {
            vka_tex_acquire(serial)
        } else {
            null_mut()
        };
        if im.is_null() {
            return None;
        }
        let read = level_0(im).map(|pixels| {
            let mut p = PnVkbCapPresent {
                bytes: pixels.len() as u64,
                width: (*im).w,
                height: (*im).h,
                pixfmt: (*im).f.vk as u32,
                ..Default::default()
            };
            plat_sha256(pixels.as_ptr().cast(), pixels.len(), &mut p.sha256);
            if let Some(png) = png.filter(|p| !p.is_empty())
                && !picture(png, &pixels, [p.width, p.height], (*im).f.vk, flip)
            {
                log(format_args!(
                    "[vk] {}: no picture of VkFormat {}",
                    png.to_string_lossy(),
                    (*im).f.vk
                ));
            }
            (p, pixels)
        });
        vka_tex_drop(im);
        read
    }
}

/// Per NVN stage of a program, a hash of the binding records of the library entry it resolves to (0 = none): a replay whose
/// library gives another refuses the capture.
///
/// # Safety
///
/// `p` is null or a program.
pub unsafe fn interfaces(p: *const PnNvnProgram) -> [u64; 6] {
    let mut said = [0; 6];
    let mut found = PnVkbProgramShaders {
        shaders: [null_mut(); 8],
        bad: 0,
    };
    // SAFETY: the caller's program; its shaders and their entries stay.
    unsafe {
        if p.is_null() || vka_prog_shaders(p, &mut found) == 0 {
            return said;
        }
        for (said, shader) in said.iter_mut().zip(found.shaders) {
            let Some(shader) = shader.as_ref() else {
                continue;
            };
            let Some(entry) = shader.drawn.shader.entry.cast::<Entry>().as_ref() else {
                continue;
            };
            let head = [
                shader.drawn.shader.key,
                entry.bind_count.into(),
                entry.vin_types,
            ];
            let mut state = [0u64; 16];
            let mut md = [0u8; 32];
            plat_sha256_init(&mut state);
            plat_sha256_update(&mut state, head.as_ptr().cast(), size_of_val(&head));
            plat_sha256_update(&mut state, (&raw const entry.vin_mask).cast(), 4);
            if !shader.drawn.shader.binds.is_null() && entry.bind_count != 0 {
                let bytes = entry.bind_count as usize * 24; // DMSH_VK_BIND_SIZE
                plat_sha256_update(&mut state, shader.drawn.shader.binds, bytes);
            }
            plat_sha256_final(&mut md, &mut state);
            *said = u64::from_le_bytes(md[..8].try_into().unwrap()) | 1;
        }
    }
    said
}

/// The shader library the replay loads, or would load.
fn library_path() -> String {
    // SAFETY: strings that stay.
    let [loaded, set, folder] = unsafe {
        [
            text(vka_shader_lib_path()),
            text(vka_rt_str(PnConfigStrId::Shlib as u32)),
            text(dm_module_dir()),
        ]
    };
    if !loaded.is_empty() {
        return loaded; // the one loaded: an older library of the same ABI while the update runs
    }
    if !set.is_empty() {
        return set;
    }
    let folder = if folder.is_empty() { "." } else { &folder };
    let [_, chain] = library_chains();
    format!("{folder}/shaders/v-{}/dmsh_vk.lib", chain.to_string_lossy())
}

// ---------- The capture ----------

/// `PnNvnCapWriter`
#[repr(C)]
struct Writer {
    file: *mut c_void,
    raw: u64,
    failed: bool,
}
// SAFETY: a file, used under the lock.
unsafe impl Send for Writer {}

unsafe extern "C" {
    // rt-nvn capture.rs
    fn pn_nvn_cap_open(w: *mut Writer, path: *const c_char) -> bool;
    fn pn_nvn_cap_begin(w: *mut Writer, tag: u32, submit: u32, n: u64);
    fn pn_nvn_cap_bytes(w: *mut Writer, data: *const c_void, n: usize);
    fn pn_nvn_cap_put(w: *mut Writer, tag: u32, submit: u32, data: *const c_void, n: usize);
    fn pn_nvn_cap_close(w: *mut Writer) -> bool;
    pub safe fn pn_nvn_cap_layout() -> *const c_char;
    pub fn pn_nvn_cap_record(
        op: u32,
        payload: *mut u8,
        size: u32,
        ops: *const RecordOps,
        ctx: *mut c_void,
    ) -> c_int;
}

/// `PnNvnCapOps`: what a walk over a record does with its addresses and its pointers to objects.
#[repr(C)]
pub struct RecordOps {
    pub addr: unsafe extern "C" fn(*mut c_void, *mut u64, u64, c_int) -> c_int,
    pub obj: unsafe extern "C" fn(*mut c_void, c_int, *mut u64, *mut u8, u32) -> c_int,
}

/// The file's format, `CAP_VERSION`.
pub const VERSION: u32 = 1;

pub const fn tag(name: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*name)
}

static WRITER: Mutex<Writer> = Mutex::new(Writer {
    file: null_mut(),
    raw: 0,
    failed: false,
});
/// The presented pixels, until the file is closed.
static PIXELS: Mutex<Vec<u8>> = Mutex::new(Vec::new());
/// `cap_stop` ran, and `nvn_cap_submit_end` undoes it; the game's threads did stop.
static HELD: AtomicBool = AtomicBool::new(false);
static STOPPED: AtomicBool = AtomicBool::new(false);

fn writer() -> MutexGuard<'static, Writer> {
    WRITER.lock().unwrap_or_else(PoisonError::into_inner)
}

macro_rules! cap_red {
    ($($arg:tt)*) => { log(format_args!("[RED] DM_NVN_CAPTURE: {}", format_args!($($arg)*))) };
}

/// The header's lines and the state set outside records.
fn put_head(w: &mut Writer, frame: c_int) {
    // SAFETY: strings that stay.
    let [commit, temp, cache, build, driver] = unsafe {
        [
            text(vka_rt_str(PnConfigStrId::BuildCommit as u32)),
            text(vka_rt_str(PnConfigStrId::Temp as u32)),
            text(vka_rt_str(PnConfigStrId::Pcache as u32)),
            text(dm_main_build_id()),
            text(vka_driver_tag()),
        ]
    };
    let d = vka_replay_device();
    // SAFETY: as above.
    let [game, device] = unsafe { [text(d.game), text(d.name)] };
    let [chain, vk_chain] = library_chains().map(|c| c.to_string_lossy().into_owned());
    let commit = if commit.is_empty() {
        "unknown"
    } else {
        &commit
    };
    let mut lines = vec![
        format!("format\t{VERSION}"),
        format!("ir_schema\t{IR_SCHEMA_VERSION}"),
        "backend\tvulkan".into(),
        format!("iface\t{INTERFACE}"),
        format!("chain\t{chain}"),
        format!("vk_chain\t{vk_chain}"),
        format!("commit\t{commit}"),
        format!("title\t{game}"),
        format!("build\t{build}"),
        format!("frame\t{frame}"),
        "frames\t1".into(),
        format!("mtl_frame\t{}", vka_frame()),
        format!("vk_shlib\t{}", library_path()),
    ];
    if !cache.is_empty() {
        lines.push(format!("vk_pcache\t{cache}"));
    } else if !temp.is_empty() {
        // (vka_pso.c's default)
        let dash = if driver.is_empty() { "" } else { "-" };
        lines.push(format!(
            "vk_pcache\t{temp}/vk_pipelines{dash}{driver}{PCACHE_GENERATION}.bin"
        ));
    }
    lines.push(format!("device\t{device}"));
    let mut head: Vec<u8> = lines
        .into_iter()
        .flat_map(|l| (l + "\n").into_bytes())
        .collect();
    for (key, value) in std::env::vars_os() {
        use std::os::unix::ffi::OsStrExt;
        let key = key.as_bytes();
        if key.starts_with(b"DM_") && key != b"DM_NVN_CAPTURE" {
            head.extend([b"env\t", key, b"=", value.as_bytes(), b"\n"].concat());
        }
    }
    let mut state = String::from("tex_pool_n\t0\n");
    let _ = write!(
        state,
        "origin_ll\t{}\nqueue_origin_ll\t{}\ndepth_zero\t{}\nnvn2\t{}\n",
        vka_origin_ll(),
        vka_queue_origin_ll(),
        vka_depth_zero(),
        vka_nvn2()
    );
    // SAFETY: the open file, a string that stays, and bytes with their count.
    unsafe {
        let layout = CStr::from_ptr(pn_nvn_cap_layout()).to_bytes();
        for (name, content) in [
            (b"HEAD", &head[..]),
            (b"LAYT", layout),
            (b"STAT", state.as_bytes()),
        ] {
            pn_nvn_cap_put(w, tag(name), 0, content.as_ptr().cast(), content.len());
        }
    }
}

unsafe extern "C" fn cap_setting() -> *const c_char {
    // SAFETY: only read.
    unsafe { vka_rt_str(PnConfigStrId::NvnCapture as u32) }
}

unsafe extern "C" fn cap_log(line: *const c_char) {
    // SAFETY: the capture's line.
    log(format_args!("{}", unsafe { text(line) }));
}

unsafe extern "C" fn cap_now() -> u64 {
    // SAFETY: set before the game runs.
    now_ns() - unsafe { g_t0_ns }
}

unsafe extern "C" fn cap_start(path: *const c_char, frame: c_int) -> bool {
    gpb_finish(); // the replay's state in the header is the last submission's
    // SAFETY: the capture's path.
    let name = unsafe { CStr::from_ptr(path) };
    if let Some(folder) = png::path(name).parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let mut w = writer();
    // SAFETY: as above, and the lock's file.
    if !unsafe { pn_nvn_cap_open(&mut *w, path) } {
        let why = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let name = name.to_string_lossy();
        cap_red!("cannot write {name} (errno {why}): capture off");
        return false;
    }
    put_head(&mut w, frame);
    true
}

unsafe extern "C" fn cap_begin(tag: u32, submit: u32, n: u64) {
    // SAFETY: the lock's file.
    unsafe { pn_nvn_cap_begin(&mut *writer(), tag, submit, n) }
}

unsafe extern "C" fn cap_bytes(p: *const c_void, n: usize) {
    // SAFETY: the lock's file and the capture's bytes.
    unsafe { pn_nvn_cap_bytes(&mut *writer(), p, n) }
}

unsafe extern "C" fn cap_close(raw: *mut u64) -> bool {
    let mut w = writer();
    *PIXELS.lock().unwrap_or_else(PoisonError::into_inner) = Vec::new();
    // SAFETY: the capture's place, and the lock's file.
    unsafe {
        raw.write(w.raw);
        pn_nvn_cap_close(&mut *w)
    }
}

unsafe extern "C" fn cap_stop() {
    static TOLD: Once = Once::new();
    gpb_finish();
    HELD.store(true, Relaxed);
    let stopped = dm_guest_stop_all(200_000_000) == 0;
    STOPPED.store(stopped, Relaxed);
    if !stopped {
        TOLD.call_once(|| cap_red!("guest threads did not stop in 200 ms: continuing"));
    }
    gpb_sub_begin();
    gpb_sub_commit();
    gpb_finish();
    vka_cap_freeze_tex(1);
    vka_shadow_cap_prepare();
}

unsafe extern "C" fn cap_record(
    op: u32,
    payload: *mut u8,
    size: u32,
    capture: *mut c_void,
) -> c_int {
    static OPS: RecordOps = RecordOps {
        addr: pn_vkb_cap_addr,
        obj: pn_vkb_cap_obj,
    };
    // SAFETY: the capture's record.
    unsafe { pn_nvn_cap_record(op, payload, size, &OPS, capture) }
}

unsafe extern "C" fn cap_texture(index: c_int, e: *mut PnVkbCapTexture) -> bool {
    // SAFETY: the capture's entry.
    unsafe {
        vka_cap_treg(
            index,
            &raw mut (*e).texture,
            (&raw mut (*e).view).cast(),
            &raw mut (*e).has_view,
            &raw mut (*e).image,
            null_mut(),
            &raw mut (*e).id,
        ) != 0
    }
}

unsafe extern "C" fn cap_textures() -> c_int {
    let mut n = 0;
    let none = null_mut;
    // SAFETY: asks how many there are.
    unsafe {
        vka_cap_treg(
            -1,
            null_mut(),
            null_mut(),
            none(),
            none(),
            &mut n,
            null_mut(),
        )
    };
    n
}

unsafe extern "C" fn cap_sampler(id: c_int, p: *mut PnTexSampler) -> bool {
    // SAFETY: the capture's place.
    unsafe { vka_cap_sreg(id, p, null_mut()) != 0 }
}

unsafe extern "C" fn cap_samplers() -> c_int {
    let (mut p, mut n) = (PnTexSampler::default(), 0);
    // SAFETY: asks how many there are.
    unsafe { vka_cap_sreg(-1, &mut p, &mut n) };
    n
}

unsafe extern "C" fn cap_read(
    im: *mut PnTexImg,
    subs: *const PnVkbCapSub,
    n: u32,
    mut out: *mut u8,
) -> *const c_char {
    // SAFETY: the capture's image, its subresources and their room; the staging memory has them once the copy is done.
    unsafe {
        let subs = std::slice::from_raw_parts(subs, n as usize);
        let Some(staging) = HostBuffer::new(staging_bytes(subs) + 16) else {
            return c"no readback buffer for a texture".as_ptr();
        };
        let Some(commands) = Commands::begin() else {
            return c"no command buffer for a texture readback".as_ptr();
        };
        copy_image(commands.cmd, im, subs, staging.buffer, false);
        if !commands.run() {
            staging.give_up();
            return c"a texture readback did not finish".as_ptr();
        }
        let mut at = 0;
        for s in subs {
            out.copy_from_nonoverlapping(staging.bytes.add(at as usize), s.bytes as usize);
            out = out.add(s.bytes as usize);
            at += padded(s.bytes);
        }
    }
    null()
}

unsafe extern "C" fn cap_program(
    p: *const PnNvnProgram,
    key: *mut [[u8; 8]; 6],
    iface: *mut [u64; 6],
) -> u8 {
    // SAFETY: the capture's program and room.
    unsafe {
        let made = |s: &u32| prog_key(p, *s, (&raw mut (*key)[*s as usize]).cast()) != 0;
        let ok = (0..(*p).nstage.min(6))
            .filter(made)
            .fold(0, |ok, s| ok | 1 << s);
        iface.write(interfaces(p));
        ok
    }
}

unsafe extern "C" fn cap_presented(
    t: *const PnNvnTexture,
    png: *const c_char,
    p: *mut PnVkbCapPresent,
    pixels: *mut *const u8,
    n: *mut usize,
) -> bool {
    // SAFETY: the capture's texture, path and places.
    unsafe {
        let png = (!png.is_null()).then(|| CStr::from_ptr(png));
        let read = digest(t, png, vka_present_origin_ll() != 0); // the presented window's origin
        let ok = read.is_some();
        let mut kept = PIXELS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((said, read)) = read {
            *p = PnVkbCapPresent {
                tex: (*p).tex,
                crop: (*p).crop,
                frame: (*p).frame,
                capture_ms: (*p).capture_ms,
                ..said
            };
            *kept = read;
        }
        // (they stay where they are until `cap_close`)
        pixels.write(if kept.is_empty() {
            null()
        } else {
            kept.as_ptr()
        });
        n.write(kept.len());
        vka_shadow_cap_prepare();
        ok
    }
}

static HOST: PnVkbCapHost = PnVkbCapHost {
    setting: cap_setting,
    log: cap_log,
    now: cap_now,
    start: cap_start,
    begin: cap_begin,
    bytes: cap_bytes,
    close: cap_close,
    stop: cap_stop,
    record: cap_record,
    shadow_on: vka_shadow_on,
    page: vka_shadow_cap_page,
    readable: nvn_host_readable,
    pools: vka_pools,
    texture: cap_texture,
    textures: cap_textures,
    sampler: cap_sampler,
    samplers: cap_samplers,
    cpu_written: vka_cap_cpuw,
    image: vka_tex_acquire,
    shared: vka_cap_shared,
    live: vka_tex_live_refs,
    release: vka_tex_drop,
    read: cap_read,
    program: cap_program,
    desc_base: nvn_dpool_base,
    presented: cap_presented,
};

/// `nvnQueueSubmitCommands`, under the submit lock, before the submission is replayed.
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_cap_submit(n: c_int, handles: *const u64) {
    // SAFETY: the submission's handles.
    unsafe { pn_vkb_cap_submit(&HOST, handles, n) }
}

/// After it: the threads `cap_stop` stopped run again.
#[unsafe(no_mangle)]
extern "C" fn nvn_cap_submit_end() {
    if !HELD.swap(false, Relaxed) {
        return;
    }
    gpb_finish();
    vka_cap_freeze_tex(0);
    if STOPPED.swap(false, Relaxed) {
        dm_guest_resume_all();
    }
}

/// `nvnQueuePresentTexture`, before the present is queued.
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_cap_present(t: *const PnNvnTexture, crop: *const [i32; 4]) {
    // SAFETY: the present's texture and crop, or null.
    unsafe { pn_vkb_cap_present(&HOST, t, crop) }
}
