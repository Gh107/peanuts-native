// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's barriers between compute dispatches, recorded as the narrowest Vulkan barrier that keeps NVN's ordering (the
//! choice: rt-rendergraph `gbar.rs`). It was `vka_gbar.c`.
//!
//! A game whose compute dispatches are many and small (Pokémon Pokopia's GPU particle emitters: up to 1,500 1-group dispatches a
//! frame, each followed by the game's barrier) paid a full ALL_COMMANDS barrier for each, about 8 us of Adreno GPU time apiece
//! (`peanuts-docs/reference/rendering.md` "A full barrier between the game's compute dispatches").
//!
//! A game barrier taken outside a draw pass is left pending here when nothing but dispatches and state was recorded since the
//! last full barrier; the command recorded next into the replay's command buffer decides what it becomes. To see every command,
//! the replay's table has the work commands of this file on top of the command encoder's: copies, fills, updates, clears, blits,
//! resolves, a pass's begin, dispatches and pipeline barriers. State commands, and the draws and clears inside a pass (a pass
//! begins with a work command, which settles anything pending), are not wrapped. Commands into any other command buffer, or from
//! any other thread, pass straight through.
//!
//! `DM_VK_BAR_NARROW=0` (live) records every game barrier as a full barrier at once. Rule B3 (`DM_VK_RG_RULES`) leaves a pass's
//! end barrier pending the same way ([`pn_vkb_gbar_pass_end`]): a pass begin the plan sees as quiet gets it for the pixel stages
//! only.

use super::Site;
use crate::texture::vk::MemoryBarrier;
use crate::texture::{PnVkbFn, write_text};
use rt_config::PnLiveControls;
use rt_rendergraph::gbar::{
    Cmd, GameBarrierStats, GameBarriers, HostBarrier, PassTarget, stats_line,
};
use rt_rendergraph::{
    PN_RG_RULE_B3_CLEAR_ONLY, PN_RG_RULE_B3_END_NARROW, PnRgBarrier, pn_rg_rule_on,
};
use rt_texture::image::PnTexImg;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{
    AtomicBool, AtomicPtr,
    Ordering::{Relaxed, SeqCst},
};

/// What the game's barriers need of the replay.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbGbarHost {
    /// The process's switches, null = their defaults.
    pub live: unsafe extern "C" fn() -> *mut PnLiveControls,
    /// A render pass is open in the replay's command buffer.
    pub pass_open: unsafe extern "C" fn() -> c_int,
    /// Rule B3: a pass begun at the record replayed may overlap the passes before it (the plan, asked on the replay's thread only).
    pub quiet: unsafe extern "C" fn() -> c_int,
    /// A memory barrier from stages and accesses to others; `line` of `file` says where.
    pub barrier: unsafe extern "C" fn(
        cmd: *mut c_void,
        src: u32,
        src_access: u32,
        dst: u32,
        dst_access: u32,
        file: *const c_char,
        line: c_int,
    ),
    /// The command buffer whose last dispatch has no barrier after it yet, an atomic, and how many such were settled by another one.
    pub dispatch_pending: *mut *mut c_void,
    pub dispatches_settled: *mut u64,
}

/// Where the replay's table has the commands that are work.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbWorkCommands {
    pub pipeline_barrier: *mut PnVkbFn,
    pub copy_buffer: *mut PnVkbFn,
    pub update_buffer: *mut PnVkbFn,
    pub fill_buffer: *mut PnVkbFn,
    pub copy_buffer_to_image: *mut PnVkbFn,
    pub copy_image_to_buffer: *mut PnVkbFn,
    pub copy_image: *mut PnVkbFn,
    pub blit_image: *mut PnVkbFn,
    pub resolve_image: *mut PnVkbFn,
    pub clear_color_image: *mut PnVkbFn,
    pub clear_depth_image: *mut PnVkbFn,
    pub begin_rendering: *mut PnVkbFn,
    pub begin_render_pass: *mut PnVkbFn,
    pub dispatch: *mut PnVkbFn,
    pub dispatch_indirect: *mut PnVkbFn,
    pub dispatch_base: *mut PnVkbFn,
}

/// A static that no lock guards.
struct Plain<T>(UnsafeCell<T>);

// SAFETY: `NEXT` is written once, before any thread records; `RULE` is the replay thread's alone.
unsafe impl<T> Sync for Plain<T> {}

/// The rule's state for the command buffer being recorded, and its counters at the last statistics line.
static RULE: Plain<(GameBarriers, GameBarrierStats)> = Plain(UnsafeCell::new((
    GameBarriers::new(),
    GameBarrierStats::none(),
)));
/// The replay's command buffer being recorded ([`pn_vkb_gbar_cb`]).
static RECORDED: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// The next pass begin in it is clear-only ([`Cmd::ClearOnly`]).
static CLEAR_ONLY: AtomicBool = AtomicBool::new(false);

/// Runs `f` on the rule's state. `f` records nothing: a barrier of the replay's comes back here.
///
/// # Safety
/// On the replay's thread.
unsafe fn rule<R>(f: impl FnOnce(&mut GameBarriers) -> R) -> R {
    // SAFETY: the one thread, and no other reference, as `f` calls nothing of the replay.
    f(unsafe { &mut (*RULE.0.get()).0 })
}

#[inline(always)]
fn ours(cmd: *mut c_void) -> bool {
    !cmd.is_null() && cmd == RECORDED.load(Relaxed)
}

/// `cmd` is about to be recorded into the replay's command buffer: the barrier the rule chose (the game's, or a pass end's left
/// pending) goes before it.
///
/// # Safety
/// `cb` is [`ours`], on the replay's thread.
#[inline(never)]
unsafe fn before(cb: *mut c_void, mut cmd: Cmd) {
    let next = next();
    if let Cmd::Begin { .. } = cmd {
        if CLEAR_ONLY.swap(false, Relaxed) {
            cmd = Cmd::ClearOnly;
        } else {
            // SAFETY: the replay's thread.
            let quiet = next.host.is_some_and(|h| unsafe { (h.quiet)() } != 0);
            cmd = Cmd::Begin { quiet };
        }
    }
    // SAFETY: as documented.
    if let (Some(b), Some(call)) = (unsafe { rule(|r| r.next(cmd)) }, next.pipeline_barrier) {
        let memory = MemoryBarrier {
            src_access: b.src_access,
            dst_access: b.dst_access,
            ..Default::default()
        };
        // SAFETY: the device's function, and a barrier that lives until it returns.
        unsafe {
            call(
                cb,
                b.src_stage,
                b.dst_stage,
                0,
                1,
                &memory,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            )
        };
    }
}

macro_rules! commands {
    ($($name:ident: $kind:expr, ($($arg:ident: $type:ty),*);)*) => {
        /// The next layer (the encoder's entries, or the driver's), and the replay.
        struct Next {
            host: Option<PnVkbGbarHost>,
            pipeline_barrier: Option<PipelineBarrier>,
            $($name: Option<unsafe extern "C" fn(*mut c_void, $($type),*)>,)*
        }

        static NEXT: Plain<Next> = Plain(UnsafeCell::new(Next {
            host: None,
            pipeline_barrier: None,
            $($name: None,)*
        }));

        $(unsafe extern "C" fn $name(cb: *mut c_void, $($arg: $type),*) {
            // SAFETY: the caller's command, handed on as it is.
            unsafe {
                if ours(cb) {
                    before(cb, $kind);
                }
                if let Some(call) = next().$name {
                    call(cb, $($arg),*);
                }
            }
        })*

        impl Next {
            /// Takes over the entries at `at` the driver has.
            ///
            /// # Safety
            /// As [`pn_vkb_gbar_install`].
            unsafe fn hook(&mut self, at: &PnVkbWorkCommands) {
                // SAFETY: per contract; `Option` of a function pointer keeps its layout.
                unsafe {
                    let to = at.pipeline_barrier.cast::<Option<PipelineBarrier>>();
                    self.pipeline_barrier = *to;
                    if (*to).is_some() {
                        *to = Some(pipeline_barrier);
                    }
                    $(
                        let to = at.$name.cast::<Option<unsafe extern "C" fn(*mut c_void, $($type),*)>>();
                        self.$name = *to;
                        if (*to).is_some() {
                            *to = Some($name);
                        }
                    )*
                }
            }
        }
    };
}

/// An array or a structure this file hands on unread.
type Data = *const c_void;
const WORK: Cmd = Cmd::Work;
/// ([`before`] says which)
const BEGIN: Cmd = Cmd::Begin { quiet: false };

commands! {
    copy_buffer: WORK, (src: u64, dst: u64, n: u32, regions: Data);
    update_buffer: WORK, (dst: u64, offset: u64, bytes: u64, data: Data);
    fill_buffer: WORK, (dst: u64, offset: u64, bytes: u64, value: u32);
    copy_buffer_to_image: WORK, (src: u64, dst: u64, layout: i32, n: u32, regions: Data);
    copy_image_to_buffer: WORK, (src: u64, layout: i32, dst: u64, n: u32, regions: Data);
    copy_image: WORK, (src: u64, src_layout: i32, dst: u64, dst_layout: i32, n: u32, regions: Data);
    blit_image: WORK, (src: u64, src_layout: i32, dst: u64, dst_layout: i32, n: u32, regions: Data, filter: i32);
    resolve_image: WORK, (src: u64, src_layout: i32, dst: u64, dst_layout: i32, n: u32, regions: Data);
    clear_color_image: WORK, (image: u64, layout: i32, value: Data, n: u32, ranges: Data);
    clear_depth_image: WORK, (image: u64, layout: i32, value: Data, n: u32, ranges: Data);
    begin_rendering: BEGIN, (info: Data);
    begin_render_pass: BEGIN, (info: Data, contents: i32);
    dispatch: Cmd::Dispatch, (x: u32, y: u32, z: u32);
    dispatch_indirect: Cmd::DispatchIndirect, (buffer: u64, offset: u64);
    dispatch_base: Cmd::Dispatch, (base_x: u32, base_y: u32, base_z: u32, x: u32, y: u32, z: u32);
}

#[inline(always)]
fn next() -> &'static Next {
    // SAFETY: written before any thread records.
    unsafe { &*NEXT.0.get() }
}

type PipelineBarrier = unsafe extern "C" fn(
    *mut c_void,
    u32,
    u32,
    u32,
    u32,
    *const MemoryBarrier,
    u32,
    Data,
    u32,
    Data,
);

/// `vkCmdPipelineBarrier`. A full barrier (every stage, every write to every read) covers anything pending; any other barrier (an
/// image's layout change, the submission's end toward the host) is work of its own: what is pending is recorded before it.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn pipeline_barrier(
    cb: *mut c_void,
    src: u32,
    dst: u32,
    flags: u32,
    n: u32,
    memory: *const MemoryBarrier,
    buffers: u32,
    buffer: Data,
    images: u32,
    image: Data,
) {
    let Some(call) = next().pipeline_barrier else {
        return;
    };
    let ours = ours(cb);
    // Compute writes to everything count as full too (no second settle), and another scoped barrier to ALL_COMMANDS leaves
    // nothing since it unordered; DM_VK_BAR_SCOPED=0 (live) keeps the rule from before them
    let (mut full, mut nothing) = (false, false);
    if ours {
        let scoped = scoped();
        for k in 0..n as usize {
            // SAFETY: the caller's `n` barriers.
            let m = unsafe { &*memory.add(k) };
            match HostBarrier::classify(
                src,
                dst,
                m.src_access,
                m.dst_access,
                buffers != 0 || images != 0,
                scoped,
            ) {
                HostBarrier::Full => {
                    full = true;
                    break;
                }
                HostBarrier::SinceNone => nothing = true,
                HostBarrier::Work => {}
            }
        }
    }
    // SAFETY: the caller's command, handed on as it is; the state on the replay's thread, whose command buffer it is.
    unsafe {
        if ours {
            before(cb, if full { Cmd::Full } else { Cmd::OtherBarrier });
        }
        call(
            cb, src, dst, flags, n, memory, buffers, buffer, images, image,
        );
        if nothing {
            rule(GameBarriers::since_nothing);
        }
    }
}

/// Puts this file's commands into the replay's table, in the place of those it has; one the driver has not stays null. Once: later
/// calls change nothing.
///
/// # Safety
/// `at` points to the table's entries, each null or the Vulkan function it is named after, and `host` to functions and variables
/// that stay. After the encoder's entries are in, before any thread records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_install(
    at: *const PnVkbWorkCommands,
    host: *const PnVkbGbarHost,
) {
    // SAFETY: per contract, nothing else reads `NEXT` yet.
    unsafe {
        let next = &mut *NEXT.0.get();
        if next.host.is_none() {
            next.host = Some(*host);
            next.hook(&*at);
        }
    }
}

fn live() -> Option<&'static PnLiveControls> {
    // SAFETY: null or the process's controls, which are atomics.
    next().host.and_then(|h| unsafe { (h.live)().as_ref() })
}

/// `DM_VK_RG_RULES`.
fn rules() -> i32 {
    live().map_or(-1, |l| l.rg_rules.load(Relaxed))
}

/// `DM_VK_BAR_SCOPED`.
fn scoped() -> bool {
    live().is_none_or(|l| l.bar_scoped.load(Relaxed))
}

/// The replay's command buffer: a submission's first, or the next part's. What came before it is not known until its first full
/// barrier.
///
/// # Safety
/// On the replay's thread, as all that follow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_cb(cmd: *mut c_void) {
    CLEAR_ONLY.store(false, Relaxed);
    // SAFETY: as documented.
    unsafe { rule(GameBarriers::reset) };
    RECORDED.store(cmd, Relaxed);
}

/// Before the command buffer ends (a part of the submission goes to the queue): what is pending or owed, recorded. A barrier in one
/// part covers the parts after it.
///
/// # Safety
/// As [`pn_vkb_gbar_cb`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_settle(cmd: *mut c_void) {
    if ours(cmd) {
        // SAFETY: as documented.
        unsafe { before(cmd, Cmd::Work) };
    }
}

/// A game barrier outside a draw pass: true = taken, false = the caller records the full barrier.
///
/// # Safety
/// As [`pn_vkb_gbar_cb`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_game(cmd: *mut c_void, bits: u32) -> bool {
    let Some(host) = next().host else {
        return false;
    };
    // (counted full; nothing changes)
    // SAFETY: as documented.
    let narrow = ours(cmd)
        && unsafe { (host.pass_open)() } == 0
        && live().is_none_or(|l| l.bar_narrow.load(Relaxed));
    // SAFETY: as documented.
    if !unsafe { rule(|r| r.game(bits, narrow)) } {
        return false;
    }
    // The dispatches before it need no barrier of the host's after them (vka_draw.c "Dispatch order"): this one is recorded before
    // any other work
    // SAFETY: the replay's variables; every thread uses the first as an atomic, this one alone counts in the second.
    unsafe {
        let pending = AtomicPtr::from_ptr(host.dispatch_pending);
        if pending
            .compare_exchange(cmd, null_mut(), SeqCst, SeqCst)
            .is_ok()
        {
            *host.dispatches_settled += 1;
        }
    }
    true
}

/// The memory an image's pass writes, none for an image whose memory is not its texture's own.
fn target(im: &PnTexImg) -> PassTarget {
    let (at, bytes) = (im.mem.addr() as u64, im.L.size);
    if im.serial == 0
        || at == 0
        || bytes == 0
        || !im.vpool.is_null()
        || !im.par.is_null()
        || im.gl_ahb != 0
        || im.m.z != 0
        || im.m.fam != 0
    {
        return PassTarget {
            serial: im.serial,
            ..PassTarget::none()
        };
    }
    PassTarget {
        serial: im.serial,
        addr_lo: at,
        addr_hi: at.checked_add(bytes).unwrap_or(0),
    }
}

/// A pass that only clears `im` begins next: it may leave what is pending as it is ([`GameBarriers::can_clear_only`]).
///
/// # Safety
/// As [`pn_vkb_gbar_cb`]; `im` is null or an image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_try_clear_only(cmd: *mut c_void, im: *const PnTexImg) {
    // SAFETY: per contract.
    let Some(im) = (unsafe { im.as_ref() }) else {
        return;
    };
    // SAFETY: as documented.
    if ours(cmd)
        && pn_rg_rule_on(rules(), PN_RG_RULE_B3_CLEAR_ONLY)
        && unsafe { rule(|r| r.can_clear_only(target(im))) }
    {
        CLEAR_ONLY.store(true, Relaxed);
    }
}

/// A pass's end barrier: recorded with what is owed, or left pending when `defer`, for the command recorded next to decide.
///
/// # Safety
/// As [`pn_vkb_gbar_cb`].
unsafe fn end(cb: *mut c_void, e: PnRgBarrier, defer: bool, to: Option<&[PassTarget]>, at: Site) {
    let e = if ours(cb) {
        // SAFETY: as documented.
        unsafe { rule(|r| r.pass_end_with_targets(e, defer, to)) }
    } else {
        Some(e)
    };
    if let (Some(e), Some(host)) = (e, next().host) {
        // SAFETY: the replay's thread and command buffer, and a file name that stays.
        unsafe {
            (host.barrier)(
                cb,
                e.src_stage,
                e.src_access,
                e.dst_stage,
                e.dst_access,
                at.0.as_ptr(),
                at.1 as c_int,
            )
        };
    }
}

/// A pass's end barrier (`vka_draw.c` `rp_end`). `rules`: `DM_VK_RG_RULES`, whose rule B3 leaves it pending. `images`: the `n`
/// images it wrote, null = not known.
///
/// # Safety
/// As [`pn_vkb_gbar_cb`]; `images` is null or has `n` images or nulls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_pass_end(
    cmd: *mut c_void,
    src: u32,
    src_access: u32,
    dst: u32,
    dst_access: u32,
    rules: i32,
    images: *const *mut PnTexImg,
    n: c_int,
) {
    let mut targets = [PassTarget::none(); GameBarriers::TARGETS];
    let to = usize::try_from(n)
        .ok()
        .and_then(|n| targets.get_mut(..n))
        .filter(|_| !images.is_null() && pn_rg_rule_on(rules, PN_RG_RULE_B3_CLEAR_ONLY));
    let to = to.map(|to| {
        for (i, t) in to.iter_mut().enumerate() {
            // SAFETY: per contract.
            *t = unsafe { (*images.add(i)).as_ref() }.map_or(PassTarget::none(), target);
        }
        &*to
    });
    let e = PnRgBarrier {
        src_stage: src,
        src_access,
        dst_stage: dst,
        dst_access,
        emit: true,
    };
    let defer = pn_rg_rule_on(rules, PN_RG_RULE_B3_END_NARROW) && scoped();
    // SAFETY: as documented.
    unsafe { end(cmd, e, defer, to, (c"gbar.rs", line!())) };
}

/// The barrier after a pass that only cleared `im`: left pending like a pass's end where such passes may be clear-only.
///
/// # Safety
/// As [`pn_vkb_gbar_try_clear_only`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_clear_end(
    cmd: *mut c_void,
    src: u32,
    src_access: u32,
    dst: u32,
    dst_access: u32,
    im: *const PnTexImg,
) {
    let rules = rules();
    let defer = pn_rg_rule_on(rules, PN_RG_RULE_B3_END_NARROW)
        && pn_rg_rule_on(rules, PN_RG_RULE_B3_CLEAR_ONLY)
        && scoped();
    let e = PnRgBarrier {
        src_stage: src,
        src_access,
        dst_stage: dst,
        dst_access,
        emit: true,
    };
    // SAFETY: per contract.
    let to = unsafe { im.as_ref() }.map(target);
    let to = to.as_ref().map(std::slice::from_ref);
    // SAFETY: as documented.
    unsafe { end(cmd, e, defer, to, (c"gbar.rs", line!())) };
}

/// The line of the replay statistics since the last one, empty when nothing was counted.
///
/// # Safety
/// As [`pn_vkb_gbar_cb`]; `out` has `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gbar_stats(out: *mut c_char, size: usize, frames: f64) {
    // SAFETY: the replay's thread.
    let (rule, said) = unsafe { &mut *RULE.0.get() };
    let line = stats_line(&rule.stats, said, frames);
    *said = rule.stats;
    // SAFETY: per contract.
    unsafe { write_text(&line, out, size) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_rendergraph::{
        PN_RG_ACC_MEM_READ as READ, PN_RG_ACC_MEM_WRITE as WRITE, PN_RG_STAGE_3D_ONLY,
        PN_RG_STAGE_ALL_COMMANDS as ALL, PN_RG_STAGE_COLOR_ATT_OUTPUT as COLOR,
        PN_RG_STAGE_COMPUTE_SHADER as COMPUTE,
    };
    use std::ptr::null;
    use std::sync::atomic::{AtomicI32, AtomicU64};
    use std::sync::{Mutex, OnceLock};

    /// What the driver and the replay were asked: a barrier's stages, a pass, a dispatch.
    #[derive(Debug, PartialEq)]
    enum Did {
        Barrier(usize, u32, u32),
        Host(u32, u32),
        Pass,
        Dispatch,
    }
    use Did::*;

    static DID: Mutex<Vec<Did>> = Mutex::new(Vec::new());
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    static RULES: AtomicI32 = AtomicI32::new(-1);
    static QUIET: AtomicI32 = AtomicI32::new(0);
    static PENDING: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static SETTLED: AtomicU64 = AtomicU64::new(0);
    static LIVE: OnceLock<PnLiveControls> = OnceLock::new();

    unsafe extern "C" fn driver_barrier(
        cb: *mut c_void,
        src: u32,
        dst: u32,
        _: u32,
        _: u32,
        _: *const MemoryBarrier,
        _: u32,
        _: Data,
        _: u32,
        _: Data,
    ) {
        DID.lock().unwrap().push(Barrier(cb.addr(), src, dst));
    }
    unsafe extern "C" fn driver_dispatch(_: *mut c_void, _: u32, _: u32, _: u32) {
        DID.lock().unwrap().push(Dispatch);
    }
    unsafe extern "C" fn driver_pass(_: *mut c_void, _: Data) {
        DID.lock().unwrap().push(Pass);
    }
    unsafe extern "C" fn host_live() -> *mut PnLiveControls {
        let live = LIVE.get_or_init(PnLiveControls::default);
        live.rg_rules.store(RULES.load(Relaxed), Relaxed);
        std::ptr::from_ref(live).cast_mut()
    }
    unsafe extern "C" fn host_open() -> c_int {
        0
    }
    unsafe extern "C" fn host_quiet() -> c_int {
        QUIET.load(Relaxed)
    }
    unsafe extern "C" fn host_barrier(
        _: *mut c_void,
        src: u32,
        _: u32,
        dst: u32,
        _: u32,
        _: *const c_char,
        _: c_int,
    ) {
        DID.lock().unwrap().push(Host(src, dst));
    }

    type DispatchFn = unsafe extern "C" fn(*mut c_void, u32, u32, u32);
    type PassFn = unsafe extern "C" fn(*mut c_void, Data);

    /// The table with this file's commands in it. The driver has no other work.
    struct Table {
        barrier: PipelineBarrier,
        dispatch: DispatchFn,
        pass: PassFn,
    }

    const OURS: *mut c_void = std::ptr::without_provenance_mut(0x10);
    const OTHER: *mut c_void = std::ptr::without_provenance_mut(0x20);

    /// Runs `f` on a new command buffer of the replay's after its first full barrier.
    fn replay(rules: u32, f: impl FnOnce(&Table)) {
        static TABLE: Mutex<Option<(PnVkbFn, PnVkbFn, PnVkbFn)>> = Mutex::new(None);
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: functions of the types the table's entries have, on the one thread that is in here.
        unsafe {
            let plain = |f: *const ()| std::mem::transmute::<*const (), PnVkbFn>(f);
            let (barrier, dispatch, pass) = *TABLE.lock().unwrap().get_or_insert_with(|| {
                let mut barrier = plain(driver_barrier as PipelineBarrier as *const ());
                let mut dispatch = plain(driver_dispatch as DispatchFn as *const ());
                let mut pass = plain(driver_pass as PassFn as *const ());
                let mut none: [PnVkbFn; 13] = [None; 13];
                let [a, b, c, d, e, f, g, h, i, j, k, l, m] = &mut none;
                let at = PnVkbWorkCommands {
                    pipeline_barrier: &mut barrier,
                    copy_buffer: a,
                    update_buffer: b,
                    fill_buffer: c,
                    copy_buffer_to_image: d,
                    copy_image_to_buffer: e,
                    copy_image: f,
                    blit_image: g,
                    resolve_image: h,
                    clear_color_image: i,
                    clear_depth_image: j,
                    begin_rendering: &mut pass,
                    begin_render_pass: k,
                    dispatch: &mut dispatch,
                    dispatch_indirect: l,
                    dispatch_base: m,
                };
                let host = PnVkbGbarHost {
                    live: host_live,
                    pass_open: host_open,
                    quiet: host_quiet,
                    barrier: host_barrier,
                    dispatch_pending: PENDING.as_ptr(),
                    dispatches_settled: SETTLED.as_ptr(),
                };
                pn_vkb_gbar_install(&at, &host);
                let once = (barrier, dispatch, pass);
                pn_vkb_gbar_install(&at, &host);
                assert!(none.iter().all(|f| f.is_none()), "what the driver lacks");
                assert!((barrier, dispatch, pass) == once, "a second time");
                once
            });
            let table = Table {
                barrier: std::mem::transmute::<PnVkbFn, PipelineBarrier>(barrier),
                dispatch: std::mem::transmute::<PnVkbFn, DispatchFn>(dispatch),
                pass: std::mem::transmute::<PnVkbFn, PassFn>(pass),
            };
            RULES.store(rules as i32, Relaxed);
            QUIET.store(0, Relaxed);
            pn_vkb_gbar_cb(OURS);
            full(&table, OURS);
            did();
            f(&table);
            pn_vkb_gbar_cb(null_mut());
            did();
        }
    }

    unsafe fn full(t: &Table, cb: *mut c_void) {
        let m = MemoryBarrier {
            src_access: WRITE,
            dst_access: READ | WRITE,
            ..Default::default()
        };
        // SAFETY: a barrier of the driver above.
        unsafe { (t.barrier)(cb, ALL, ALL, 0, 1, &m, 0, null(), 0, null()) };
    }

    fn did() -> Vec<Did> {
        std::mem::take(&mut DID.lock().unwrap())
    }

    /// The end of a pass that wrote `images`.
    unsafe fn pass_end(images: &[*mut PnTexImg]) {
        let (n, rules) = (images.len() as c_int, RULES.load(Relaxed));
        // SAFETY: images that live.
        unsafe {
            pn_vkb_gbar_pass_end(
                OURS,
                COLOR,
                0x100,
                ALL,
                READ | WRITE,
                rules,
                images.as_ptr(),
                n,
            )
        };
    }

    fn image(serial: u64, at: usize) -> Box<PnTexImg> {
        // SAFETY: integers, floats and pointers.
        let mut im: Box<PnTexImg> = Box::new(unsafe { std::mem::zeroed() });
        im.serial = serial;
        im.mem = std::ptr::without_provenance(at);
        im.L.size = 0x1000;
        im
    }

    #[test]
    fn the_command_after_a_game_barrier_decides_it() {
        replay(0, |t| unsafe {
            (t.dispatch)(OURS, 1, 1, 1);
            PENDING.store(OURS, Relaxed);
            let settled = SETTLED.load(Relaxed);
            assert!(pn_vkb_gbar_game(OURS, 0));
            assert!(PENDING.load(Relaxed).is_null());
            assert_eq!(SETTLED.load(Relaxed), settled + 1);
            // other command buffers pass straight through, and their barriers are recorded in full
            (t.dispatch)(OTHER, 1, 1, 1);
            (t.dispatch)(null_mut(), 1, 1, 1);
            assert!(!pn_vkb_gbar_game(OTHER, 0));
            pn_vkb_gbar_settle(OTHER);
            assert_eq!(did(), [Dispatch, Dispatch, Dispatch]);
            (t.dispatch)(OURS, 1, 1, 1);
            (t.pass)(OURS, null());
            let ours = OURS.addr();
            assert_eq!(
                did(),
                [
                    Barrier(ours, COMPUTE, COMPUTE),
                    Dispatch,
                    Barrier(ours, COMPUTE, ALL),
                    Pass
                ]
            );
            assert!(!pn_vkb_gbar_game(OURS, 0), "after other work: in full");
        });
    }

    #[test]
    fn what_is_pending_is_recorded_before_the_part_ends_and_a_full_barrier_covers_it() {
        replay(0, |t| unsafe {
            for covered in [false, true] {
                full(t, OURS);
                (t.dispatch)(OURS, 1, 1, 1);
                assert!(pn_vkb_gbar_game(OURS, 0));
                did();
                if covered {
                    full(t, OURS);
                }
                pn_vkb_gbar_settle(OURS);
                let to = if covered { ALL } else { COMPUTE };
                assert_eq!(did(), [Barrier(OURS.addr(), to, ALL)]);
            }
        });
    }

    #[test]
    fn a_pass_end_waits_for_the_next_command_with_rule_b3_only() {
        replay(0, |_| unsafe {
            pass_end(&[]);
            assert_eq!(did(), [Host(COLOR, ALL)]);
        });
        for (quiet, to) in [(1, PN_RG_STAGE_3D_ONLY), (0, ALL)] {
            replay(PN_RG_RULE_B3_END_NARROW, |t| unsafe {
                pass_end(&[]);
                assert_eq!(did(), []);
                QUIET.store(quiet, Relaxed);
                (t.pass)(OURS, null());
                assert_eq!(did(), [Barrier(OURS.addr(), COLOR, to), Pass]);
            });
        }
    }

    #[test]
    fn a_clear_of_other_memory_leaves_a_pass_end_pending() {
        const BOTH: u32 = PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_CLEAR_ONLY;
        let mut drawn = image(1, 0x1000);
        let mut shared = image(3, 0x4000);
        shared.m.fam = 1;
        for (rules, cleared, passes_over) in [
            (BOTH, image(2, 0x2000), true),
            (BOTH, image(2, 0x1800), false),
            (BOTH, shared, false),
            (PN_RG_RULE_B3_END_NARROW, image(2, 0x2000), false),
        ] {
            replay(rules, |t| unsafe {
                pass_end(&[&mut *drawn]);
                pn_vkb_gbar_try_clear_only(OURS, &*cleared);
                (t.pass)(OURS, null());
                if passes_over {
                    assert_eq!(did(), [Pass]);
                    // its own barrier joins the one that waits, and the flag was for one pass
                    pn_vkb_gbar_clear_end(OURS, 0x100, 0x400, ALL, READ | WRITE, &*cleared);
                    (t.pass)(OURS, null());
                    assert_eq!(did(), [Barrier(OURS.addr(), COLOR | 0x100, ALL), Pass]);
                } else {
                    assert_eq!(did(), [Barrier(OURS.addr(), COLOR, ALL), Pass]);
                }
            });
        }
    }
    #[test]
    fn the_switch_turned_off_between_passes_records_what_waits() {
        let (mut drawn, cleared) = (image(1, 0x1000), image(2, 0x2000));
        replay(
            PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_CLEAR_ONLY,
            |t| unsafe {
                pass_end(&[&mut *drawn]);
                pn_vkb_gbar_try_clear_only(OURS, &*cleared);
                (t.pass)(OURS, null());
                RULES.store(-1, Relaxed);
                pn_vkb_gbar_clear_end(OURS, 0x100, 0x400, ALL, READ | WRITE, &*cleared);
                (t.pass)(OURS, null());
                assert_eq!(did(), [Pass, Host(COLOR | 0x100, ALL), Pass]);
            },
        );
    }
}
