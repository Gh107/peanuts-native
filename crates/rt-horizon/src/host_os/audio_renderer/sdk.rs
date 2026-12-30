// SPDX-License-Identifier: GPL-3.0-only
// How the layouts are found is from igawa6's C implementation in engine/host/hle_audren.c.
//! The SDK's own renderer: which functions render a frame, and what of its objects' layout only its code tells.

use super::super::{die, guest_sym};
use rt_config::log::{Hex, log};
use std::ffi::{CStr, c_int, c_void};
use std::mem::transmute;
use std::sync::OnceLock;

/// The SDK's function of a mangled name.
pub(super) fn need(name: &CStr) -> *mut c_void {
    // SAFETY: a C string.
    let function = unsafe { guest_sym(name.as_ptr()) };
    if function.is_null() {
        die(format_args!(
            "audren: missing SDK symbol {}",
            name.to_string_lossy()
        ));
    }
    function
}

/// The SDK's function of a mangled name, looked up once.
macro_rules! sdk {
    ($name:literal, $type:ty) => {{
        static FOUND: std::sync::OnceLock<$type> = std::sync::OnceLock::new();
        *FOUND.get_or_init(|| {
            let function = sdk::need($name);
            // SAFETY: the function of that name, whose type is `$type`.
            #[allow(unused_unsafe)] // where the macro is used in an unsafe block
            unsafe {
                std::mem::transmute::<*mut c_void, $type>(function)
            }
        })
    }};
}
pub(super) use sdk;

/// A `nn::Span<std::byte>`, passed and returned in registers.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Span {
    pub start: *mut u8,
    pub len: usize,
}

type OfSystem = unsafe extern "C" fn(*mut u8) -> c_int;
type Buffer = unsafe extern "C" fn(*mut u8) -> *mut u8;
type Size = unsafe extern "C" fn(*mut u8) -> usize;
type Generate = unsafe extern "C" fn(*mut u8, *mut u8, usize) -> usize;
type GenerateSpan = unsafe extern "C" fn(*mut u8, Span) -> Span;
type Lock = unsafe extern "C" fn(*mut c_void);

/// How an AudioRenderSystem is read.
///
/// SDK 20's (The Legend of Zelda: Breath of the Wild 1.9.0) has another layout: the member functions for mode, device and command buffer
/// are inlined (sdk+0x22a70c ExecuteAudioRendererRendering: +0x48 rendering device and +0x4c execution mode, both must be 1; +0xf8 / +0x100
/// command buffer start / length), GenerateCommand takes a span and returns one (the generated command list), and the mutex UpdateImpl
/// holds is at +0x2d0 (+0x1f0 in SDK 16). The layout is recognized by the span form of GenerateCommand.
enum Layout {
    Sdk16 {
        mode: OfSystem,
        device: OfSystem,
        buffer: Buffer,
        buffer_size: Size,
        generate: Generate,
    },
    Sdk20 {
        generate: GenerateSpan,
    },
}

/// What renders a frame.
pub(super) struct Renderer {
    layout: Layout,
    /// The offset of the lock RequestUpdate holds, and the functions of its kind.
    lock_at: usize,
    lock: Lock,
    unlock: Lock,
    set_time_max: unsafe extern "C" fn(*mut c_void, u32),
    set_up: unsafe extern "C" fn(*mut c_void, *const c_void, usize),
    process: unsafe extern "C" fn(*mut c_void),
}

/// CommandListProcessor: 0x58 bytes, 0x60 in SDK 21, whose Process reads +0x58.
#[repr(C, align(16))]
struct Processor([u64; 16]);

impl Renderer {
    /// The SDK's, looked up at the first render.
    pub(super) fn get() -> &'static Self {
        static FOUND: OnceLock<Renderer> = OnceLock::new();
        FOUND.get_or_init(Self::find)
    }

    fn find() -> Self {
        let span = c"_ZN2nn5audio6server17AudioRenderSystem15GenerateCommandENS_4SpanISt4byteEE";
        // SAFETY (here and below): a C string, and the functions of these names with their types.
        let span = unsafe { guest_sym(span.as_ptr()) };
        let layout = unsafe {
            if span.is_null() {
                Layout::Sdk16 {
                    mode: transmute::<*mut c_void, OfSystem>(need(c"_ZNK2nn5audio6server17AudioRenderSystem16GetExecutionModeEv")),
                    device: transmute::<*mut c_void, OfSystem>(need(c"_ZNK2nn5audio6server17AudioRenderSystem18GetRenderingDeviceEv")),
                    buffer: transmute::<*mut c_void, Buffer>(need(c"_ZNK2nn5audio6server17AudioRenderSystem26GetCommandBufferWorkBufferEv")),
                    buffer_size: transmute::<*mut c_void, Size>(need(c"_ZNK2nn5audio6server17AudioRenderSystem30GetCommandBufferWorkBufferSizeEv")),
                    generate: transmute::<*mut c_void, Generate>(need(c"_ZN2nn5audio6server17AudioRenderSystem15GenerateCommandEPvm")),
                }
            } else {
                Layout::Sdk20 {
                    generate: transmute::<*mut c_void, GenerateSpan>(span),
                }
            }
        };
        // SDK 20's update function reads the tick and calls the one that takes the lock. There the offset is read off the code too: SDK
        // 22.2.8 locks the SdkMutexType at +0x2d8, not +0x2d0 (a lock word written into the field before the mutex excluded nothing, and the
        // render thread crashed in AddressInfo::GetReference while RequestUpdate rewrote a voice). +0x2d0 stays when the prologue shows no
        // SdkMutexType::Lock.
        let (found, lock_at) = match layout {
            Layout::Sdk20 { .. } => (
                update_lock(c"_ZN2nn5audio6server17AudioRenderSystem10UpdateImplEPvmS3_mPKvm")
                    .filter(|lock| !lock.os),
                0x2d0,
            ),
            Layout::Sdk16 { .. } => (
                update_lock(c"_ZN2nn5audio6server17AudioRenderSystem6UpdateEPvmS3_mPKvm"),
                0x1f0,
            ),
        };
        let lock_at = found.as_ref().map_or(lock_at, |lock| lock.at);
        let os = found.is_some_and(|lock| lock.os);
        // SdkMutexType is looked up only when the SDK uses it: SDK 3.5.1 has none (OCTOPATH TRAVELER: LockMutex at +0x1f8)
        let (lock, unlock) = if os {
            (
                need(c"_ZN2nn2os9LockMutexEPNS0_9MutexTypeE"),
                need(c"_ZN2nn2os11UnlockMutexEPNS0_9MutexTypeE"),
            )
        } else {
            (
                need(c"_ZN2nn2os12SdkMutexType4LockEv"),
                need(c"_ZN2nn2os12SdkMutexType6UnlockEv"),
            )
        };
        log(format_args!(
            "audren: AudioRenderSystem in the SDK {} layout (update lock {} at +{})",
            if matches!(layout, Layout::Sdk20 { .. }) {
                "20"
            } else {
                "16"
            },
            if os {
                "nn::os::MutexType"
            } else {
                "SdkMutexType"
            },
            Hex(lock_at as u64)
        ));
        unsafe {
            Self {
                layout,
                lock_at,
                lock: transmute::<*mut c_void, Lock>(lock),
                unlock: transmute::<*mut c_void, Lock>(unlock),
                set_time_max: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, u32)>(
                    need(c"_ZN2nn5audio3dsp20CommandListProcessor17SetProcessTimeMaxEj"),
                ),
                set_up: transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *const c_void, usize),
                >(need(
                    c"_ZN2nn5audio3dsp20CommandListProcessor5SetupEPKvm",
                )),
                process: transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(need(
                    c"_ZN2nn5audio3dsp20CommandListProcessor7ProcessEv",
                )),
            }
        }
    }

    /// DeviceSink's command ID by the SDK's layout, which the first full list can correct.
    pub(super) fn sink_id(&self) -> i32 {
        match self.layout {
            Layout::Sdk16 { .. } => 0x13,
            Layout::Sdk20 { .. } => 0x14,
        }
    }

    /// Whether the system is one that renders on the CPU when it is asked to, which is what a manual render needs.
    ///
    /// # Safety
    /// `system` is an open AudioRenderSystem.
    pub(super) unsafe fn is_manual(&self, system: *mut u8) -> bool {
        // SAFETY: the caller's contract, and the layout's fields.
        let (mode, device) = unsafe {
            match self.layout {
                Layout::Sdk16 { mode, device, .. } => (mode(system), device(system)),
                Layout::Sdk20 { .. } => (
                    system.add(0x4c).cast::<i32>().read(),
                    system.add(0x48).cast::<i32>().read(),
                ),
            }
        };
        mode == 1 && device == 1
    }

    /// Generates a frame's commands. This must exclude the game thread's RequestUpdate, which holds the lock: the SDK's own system thread
    /// (SendCommandToDsp) generates under the same one.
    ///
    /// # Safety
    /// As [`Self::is_manual`].
    pub(super) unsafe fn generate(&self, system: *mut u8) -> Span {
        // SAFETY: the caller's contract.
        unsafe {
            let lock = system.add(self.lock_at).cast();
            (self.lock)(lock);
            let list = match self.layout {
                Layout::Sdk16 {
                    buffer,
                    buffer_size,
                    generate,
                    ..
                } => {
                    let start = buffer(system);
                    let len = generate(system, start, buffer_size(system));
                    Span { start, len }
                }
                Layout::Sdk20 { generate } => {
                    let start = system.add(0xf8).cast::<*mut u8>().read();
                    let len = system.add(0x100).cast::<usize>().read();
                    generate(system, Span { start, len })
                }
            };
            (self.unlock)(lock);
            list
        }
    }

    /// Runs the commands on this thread, outside the update lock, as the SDK does.
    ///
    /// # Safety
    /// `list` is what [`Self::generate`] gave.
    pub(super) unsafe fn process(&self, list: Span) {
        let mut processor = Processor([0; 16]);
        let processor = (&raw mut processor).cast();
        // SAFETY: the caller's contract; the processor has room for every SDK's.
        unsafe {
            (self.set_time_max)(processor, u32::MAX);
            (self.set_up)(processor, list.start.cast(), list.len);
            (self.process)(processor);
        }
    }
}

#[derive(Debug, PartialEq)]
struct UpdateLock {
    at: usize,
    /// nn::os::MutexType, else SdkMutexType.
    os: bool,
}

/// What a call in the SDK's code reaches: through a PLT stub (adrp x16; ldr x17, [x16, #off]; …; br x17) the function in its GOT slot,
/// which the loader bound; else the address itself.
///
/// # Safety
/// `at` points to two instructions of the SDK, and a stub's slot is readable.
unsafe fn call_target(at: *const u32) -> *const c_void {
    // SAFETY: the caller's contract.
    unsafe {
        let (page, load) = (at.read(), at.add(1).read());
        if page & 0x9f00_001f != 0x9000_0010 || load & 0xffc0_03ff != 0xf940_0211 {
            return at.cast();
        }
        // immhi:immlo, 21 bits with their sign, in pages of 4 KB
        let imm = (page >> 5 & 0x7_ffff) << 2 | (page >> 29 & 3);
        let pages = i64::from((imm << 11) as i32 >> 11) << 12;
        let slot = (at.addr() & !0xfff)
            .wrapping_add_signed(pages as isize)
            .wrapping_add((load >> 10 & 0xfff) as usize * 8);
        at.with_addr(slot).cast::<*const c_void>().read()
    }
}

/// The lock the update function `name` takes at its start, read off the SDK's own code: nn::os::LockMutex(MutexType*) at +0x1f8 in SDK
/// 3.5.1 (OCTOPATH TRAVELER), +0x1d0 in SDK 4.4.0 (Mario Kart 8 Deluxe) and at +0x1d8 in SDK 6.4 to 8.2, SdkMutexType::Lock at +0x1d8 in SDK
/// 10.4 to 11.4, +0x1f0 in 13.3 to 16.2, +0x1f8 in 17.5 (the sdk builds of 24 games on hand; 19 and 20 inline it). The SDK 16 layout taken for
/// all of them wrote a lock word into another field and excluded nothing.
///
/// The prologue copies `this`, adds the offset into a register and moves it to x0 before the first `bl`, a PLT stub whose GOT slot the
/// loader bound to one of the two functions; anything else is `None`.
fn update_lock(name: &CStr) -> Option<UpdateLock> {
    // SAFETY: C strings.
    let find = |name: &CStr| unsafe { guest_sym(name.as_ptr()) }.cast_const();
    let code = find(name).cast::<u32>();
    if code.is_null() {
        return None;
    }
    let os_lock = find(c"_ZN2nn2os9LockMutexEPNS0_9MutexTypeE");
    let sdk_lock = find(c"_ZN2nn2os12SdkMutexType4LockEv");
    // SAFETY: the function's first instructions.
    unsafe { lock_in(code, os_lock, sdk_lock) }
}

/// # Safety
/// `code` points to a function of 24 instructions, or one with a call before that.
unsafe fn lock_in(
    code: *const u32,
    os_lock: *const c_void,
    sdk_lock: *const c_void,
) -> Option<UpdateLock> {
    // the registers that hold `this`, the offset from it that a register was given, and the one in x0
    let mut this = 1u32;
    let mut offset = [None::<usize>; 32];
    let mut first = None;
    for i in 0..24 {
        // SAFETY: the caller's contract.
        let word = unsafe { code.add(i).read() };
        let field = |shift: u32| (word >> shift & 31) as usize;
        let (to, from, moved) = (field(0), field(5), field(16));
        if word & 0xffe0_ffe0 == 0xaa00_03e0 {
            // mov to, moved
            if this >> moved & 1 != 0 {
                this |= 1 << to;
            }
            *(if to == 0 { &mut first } else { &mut offset[to] }) = offset[moved];
        } else if word & 0xffc0_0000 == 0x9100_0000 && from != 31 && this >> from & 1 != 0 {
            offset[to] = Some((word >> 10 & 0xfff) as usize); // add to, this, #imm12
            if to == 0 {
                first = offset[0];
            }
        } else if word & 0xfc00_0000 == 0x9400_0000 {
            // SAFETY: the first bl's target.
            let target = unsafe {
                let words = (word << 6) as i32 >> 6;
                call_target(code.add(i).offset(words as isize))
            };
            let os = target == os_lock;
            if target.is_null() || (!os && target != sdk_lock) {
                return None;
            }
            return first.map(|at| UpdateLock { at, os });
        }
    }
    None
}

/// Where the AudioRenderSystem sits inside AudioRendererImpl, read off the SDK's own ExecuteAudioRendererRendering: its prologue adds the
/// offset to `this` (x0) before the first branch. +0x60 in SDK 16 and 20 (`add x0, x0, #0x60` and a jump), +0x50 in SDK 3.4 (SteamWorld
/// Dig: `add x19, x0, #0x50`, sdk+0x188a10). SDK 16's taken for SDK 3.4 read other fields as the execution mode and rendering device, so
/// every render of the render thread failed with 0x40299 and played silence; only the game's updates rendered (catch-up frames, one an
/// update at 60 Hz), heard as chopped sound. Anything not found keeps +0x60.
pub(super) fn system_in_impl() -> usize {
    static FOUND: OnceLock<usize> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let name = c"_ZN2nn5audio6server24AudioRendererManagerImpl17AudioRendererImpl29ExecuteAudioRendererRenderingEv";
        // SAFETY: a C string; the function's first instructions, or null.
        let code = unsafe { guest_sym(name.as_ptr()) }.cast_const().cast::<u32>();
        let at = unsafe { offset_of_this(code) }.unwrap_or(0x60);
        log(format_args!(
            "audren: AudioRenderSystem at +{} in AudioRendererImpl",
            Hex(at as u64)
        ));
        at
    })
}

/// # Safety
/// `code` is null or points to a function.
unsafe fn offset_of_this(code: *const u32) -> Option<usize> {
    if code.is_null() {
        return None;
    }
    for i in 0..16 {
        // SAFETY: the caller's contract: nothing is read past the first branch.
        let word = unsafe { code.add(i).read() };
        if word & 0xffc0_03e0 == 0x9100_0000 {
            return Some((word >> 10 & 0xfff) as usize); // add xd, x0, #imm12
        }
        if word & 0x7c00_0000 == 0x1400_0000 {
            return None; // b / bl
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page with the SDK's code, and the GOT slots its PLT stubs read.
    #[repr(C, align(4096))]
    struct Page {
        code: [u32; 32],
        slots: [*const c_void; 2],
    }

    const NOP: u32 = 0xd503_201f;
    const fn mov(to: u32, from: u32) -> u32 {
        0xaa00_03e0 | from << 16 | to
    }
    const fn add(to: u32, from: u32, n: u32) -> u32 {
        0x9100_0000 | n << 10 | from << 5 | to
    }
    const fn call(words: u32) -> u32 {
        0x9400_0000 | words
    }

    #[test]
    fn the_update_lock_by_the_prologue() {
        let functions = [1u32, 2];
        let [os, sdk] = [&functions[0], &functions[1]].map(|f| std::ptr::from_ref(f).cast());
        let lock = |prologue: &[u32], target: usize| {
            let mut page = Page {
                code: [NOP; 32],
                slots: [os, sdk],
            };
            page.code[..prologue.len()].copy_from_slice(prologue);
            // the stub: adrp x16, this page; ldr x17, [x16, #slot]
            page.code[28] = 0x9000_0010;
            page.code[29] = 0xf940_0211 | (16 + target as u32) << 10;
            // SAFETY: the page's code.
            unsafe { lock_in(page.code.as_ptr(), os, sdk) }
        };
        // SDK 4.4.0: mov x19, x0; add x20, x19, #0x1d0; mov x0, x20; bl LockMutex
        let mk8 = [mov(19, 0), add(20, 19, 0x1d0), mov(0, 20), call(25)];
        assert_eq!(
            lock(&mk8, 0),
            Some(UpdateLock {
                at: 0x1d0,
                os: true
            })
        );
        // SDK 16: add x0, x0, #0x1f0; bl SdkMutexType::Lock
        let sdk16 = [NOP, add(0, 0, 0x1f0), call(26)];
        assert_eq!(
            lock(&sdk16, 1),
            Some(UpdateLock {
                at: 0x1f0,
                os: false
            })
        );
        // a call of something else first, an offset not from `this`, and no call at all
        assert_eq!(lock(&[add(0, 0, 0x1f0), call(3)], 1), None);
        assert_eq!(lock(&[add(0, 1, 0x1f0), call(27)], 1), None);
        assert_eq!(lock(&[mov(19, 0)], 1), None);
    }

    #[test]
    fn the_system_in_the_impl() {
        let at = |code: &[u32]| unsafe { offset_of_this(code.as_ptr()) };
        let jump = 0x1400_0008;
        assert_eq!(at(&[add(0, 0, 0x60), jump]), Some(0x60));
        assert_eq!(at(&[NOP, NOP, add(19, 0, 0x50), call(4)]), Some(0x50));
        assert_eq!(at(&[add(0, 0, 0), jump]), Some(0));
        assert_eq!(at(&[jump, add(0, 0, 0x60)]), None);
        assert_eq!(at(&[NOP; 16]), None);
        // SAFETY: null is none.
        assert_eq!(unsafe { offset_of_this(std::ptr::null()) }, None);
    }
}
