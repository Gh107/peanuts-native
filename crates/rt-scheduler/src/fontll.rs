// SPDX-License-Identifier: GPL-3.0-only
//! ScalableFontEngine calls from hle_fontll.c. The SDK keeps one engine per
//! core. Keep ownership across calls until a higher priority thread takes it
//! or the owner blocks. Never hold the engine table lock across SDK code.
use crate::font_engines::{PN_FONT_ENGINES, PnFontAnswer, PnFontEngines, PnFontStep};
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Ptr = *mut c_void;
type FontFn = unsafe extern "C" fn(Ptr, u64, u64, u64, u64, u64, u64, u64) -> u64;
unsafe extern "C" {
    fn guest_sym(name: *const c_char) -> Ptr;
    safe fn dm_thread_id_self() -> u64;
    safe fn dm_thread_core_excl_wait(owner: u64) -> i32;
    safe fn dm_thread_native_wait(entering: i32);
    safe fn dm_core_excl_set(held: i32);
    fn dm_thread_describe(id: u64, buf: *mut c_char, n: usize);
    static mut dm_core_excl_release: Option<extern "C" fn()>;
    static mut dm_fontll_enter: Option<unsafe extern "C" fn(Ptr, *const c_char) -> Ptr>;
    static mut dm_fontll_leave: Option<extern "C" fn(Ptr)>;
}

// Linux host tests link the same archive across multiple CGUs. Weak fallback definitions
// let tests without hle_thread.c link while t_peanuts_fontll's strong definitions override them.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
core::arch::global_asm!(
    ".pushsection .text.fontll_weak,\"ax\",%progbits",
    ".weak guest_sym",
    ".type guest_sym,%function",
    "guest_sym: xor eax, eax; ret",
    ".weak dm_thread_id_self",
    ".type dm_thread_id_self,%function",
    "dm_thread_id_self: xor eax, eax; ret",
    ".weak dm_thread_core_excl_wait",
    ".type dm_thread_core_excl_wait,%function",
    "dm_thread_core_excl_wait: xor eax, eax; ret",
    ".weak dm_thread_native_wait",
    ".type dm_thread_native_wait,%function",
    "dm_thread_native_wait: xor eax, eax; ret",
    ".weak dm_core_excl_set",
    ".type dm_core_excl_set,%function",
    "dm_core_excl_set: xor eax, eax; ret",
    ".weak dm_thread_describe",
    ".type dm_thread_describe,%function",
    "dm_thread_describe: xor eax, eax; ret",
    ".popsection",
    ".pushsection .bss.fontll_weak,\"aw\",%nobits",
    ".p2align 3",
    ".weak dm_core_excl_release",
    ".type dm_core_excl_release,%object",
    "dm_core_excl_release: .zero 8",
    ".size dm_core_excl_release, 8",
    ".weak dm_fontll_enter",
    ".type dm_fontll_enter,%object",
    "dm_fontll_enter: .zero 8",
    ".size dm_fontll_enter, 8",
    ".weak dm_fontll_leave",
    ".type dm_fontll_leave,%object",
    "dm_fontll_leave: .zero 8",
    ".size dm_fontll_leave, 8",
    ".popsection",
);

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
core::arch::global_asm!(
    ".pushsection .text.fontll_weak,\"ax\",%progbits",
    ".p2align 2",
    ".weak guest_sym",
    ".type guest_sym,%function",
    "guest_sym: mov x0, #0; ret",
    ".weak dm_thread_id_self",
    ".type dm_thread_id_self,%function",
    "dm_thread_id_self: mov x0, #0; ret",
    ".weak dm_thread_core_excl_wait",
    ".type dm_thread_core_excl_wait,%function",
    "dm_thread_core_excl_wait: mov x0, #0; ret",
    ".weak dm_thread_native_wait",
    ".type dm_thread_native_wait,%function",
    "dm_thread_native_wait: mov x0, #0; ret",
    ".weak dm_core_excl_set",
    ".type dm_core_excl_set,%function",
    "dm_core_excl_set: mov x0, #0; ret",
    ".weak dm_thread_describe",
    ".type dm_thread_describe,%function",
    "dm_thread_describe: mov x0, #0; ret",
    ".popsection",
    ".pushsection .bss.fontll_weak,\"aw\",%nobits",
    ".p2align 3",
    ".weak dm_core_excl_release",
    ".type dm_core_excl_release,%object",
    "dm_core_excl_release: .zero 8",
    ".size dm_core_excl_release, 8",
    ".weak dm_fontll_enter",
    ".type dm_fontll_enter,%object",
    "dm_fontll_enter: .zero 8",
    ".size dm_fontll_enter, 8",
    ".weak dm_fontll_leave",
    ".type dm_fontll_leave,%object",
    "dm_fontll_leave: .zero 8",
    ".size dm_fontll_leave, 8",
    ".popsection",
);

// Lock order: HLE's own lock, this table, then hle_thread.c's G.
// Keep the description buffers off the guest's potentially 8 KiB stack.
struct State {
    table: PnFontEngines,
    who: [[c_char; 160]; 2],
    full_reported: bool,
}
static STATE: Mutex<State> = Mutex::new(State {
    // SAFETY: the C-layout table contains only integer fields. Zero means unused.
    table: unsafe { std::mem::zeroed() },
    who: [[0; 160]; 2],
    full_reported: false,
});
static CHANGED: Condvar = Condvar::new();
const HOST: u64 = 1 << 63;
thread_local! { static WAITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

fn font_release_locked(table: &mut PnFontEngines, me: u64) {
    let r = table.release(me);
    dm_core_excl_set(i32::from(r.held));
    if r.wake {
        CHANGED.notify_all();
    }
}

extern "C" fn font_release_self() {
    if WAITING.get() {
        return;
    }
    let me = dm_thread_id_self();
    if me == 0 {
        dm_core_excl_set(0);
        return;
    }
    font_release_locked(&mut STATE.lock().unwrap().table, me);
}

fn describe(id: u64, buf: &mut [c_char; 160]) -> &CStr {
    // SAFETY: the host writes a terminated string even for an unknown thread.
    unsafe {
        dm_thread_describe(
            if id & HOST == 0 { id } else { 0 },
            buf.as_mut_ptr(),
            buf.len(),
        );
        CStr::from_ptr(buf.as_ptr())
    }
}

#[cold]
fn report(engine: Ptr, what: &CStr, me: u64, r: PnFontAnswer, who: &mut [[c_char; 160]; 2]) {
    let [a, b] = who;
    let caller = describe(me, a).to_string_lossy();
    let owner = describe(r.owner, b).to_string_lossy();
    let what = what.to_string_lossy();
    if r.step == PnFontStep::Take {
        log(format_args!(
            "font engine {engine:p}: {caller} takes it in {what} from {owner} between two of its calls (take-over {})",
            r.say
        ));
    } else {
        let why = if r.step == PnFontStep::WaitCall {
            "inside a call"
        } else {
            "until it blocks"
        };
        log(format_args!(
            "font engine {engine:p}: {caller} waits in {what} for {owner}, {why} (wait {}; two threads of one core in one engine, which Horizon's core keeps apart)",
            r.say
        ));
    }
}

fn font_enter(engine: Ptr, what: &CStr) -> Option<usize> {
    let me = match dm_thread_id_self() {
        0 => (unsafe { libc::pthread_self() as u64 }) | HOST,
        id => id,
    };
    let mut state = STATE.lock().unwrap();
    let Some(at) = state.table.place(engine as u64) else {
        if !state.full_reported {
            state.full_reported = true;
            log(format_args!(
                "[RED] more than {PN_FONT_ENGINES} font engines: engine {engine:p} is used without the exclusion of a core (hle_fontll.c)"
            ));
        }
        return None;
    };
    loop {
        let r = state
            .table
            .ask(at, me, |owner| dm_thread_core_excl_wait(owner) != 0);
        if r.say != 0 {
            report(engine, what, me, r, &mut state.who);
        }
        if matches!(r.step, PnFontStep::Enter | PnFontStep::Take) {
            break;
        }

        font_release_locked(&mut state.table, me);
        state.table.engines[at].waiters += 1;
        // An owner may be paused without reaching an SVC. Recheck after 1 ms
        // of monotonic time, including the transition into the native wait.
        let start = Instant::now();
        // Already released idle engines. Suppress the recursive release from
        // native_wait(1) while we hold STATE, preserving any enclosing call.
        WAITING.set(true);
        dm_thread_native_wait(1);
        WAITING.set(false);
        let timeout = Duration::from_millis(1).saturating_sub(start.elapsed());
        let (guard, _) = CHANGED.wait_timeout(state, timeout).unwrap();
        drop(guard);
        // Leaving a native wait can park until a resume. Never hold STATE here.
        dm_thread_native_wait(0);
        state = STATE.lock().unwrap();
        state.table.engines[at].waiters -= 1;
    }
    if me & HOST == 0 {
        dm_core_excl_set(1);
    }
    Some(at)
}

fn font_leave(slot: Option<usize>, finalized: bool) {
    if let Some(at) = slot {
        if STATE.lock().unwrap().table.leave(at, finalized) {
            CHANGED.notify_all();
        }
    }
}

// Initialize and LoadFont in hle_sdk16.c pass the slot back as an opaque token.
unsafe extern "C" fn font_enter_load(engine: Ptr, what: *const c_char) -> Ptr {
    font_enter(engine, unsafe { CStr::from_ptr(what) })
        .map_or(std::ptr::null_mut(), |at| (at + 1) as Ptr)
}
extern "C" fn font_leave_load(token: Ptr) {
    font_leave((token as usize).checked_sub(1), false);
}

#[unsafe(no_mangle)]
extern "C" fn pn_fontll_attach() {
    // SAFETY: the host loads the callbacks before starting any guest threads.
    unsafe {
        dm_fontll_enter = Some(font_enter_load);
        dm_fontll_leave = Some(font_leave_load);
        dm_core_excl_release = Some(font_release_self);
    }
}

#[cfg(target_os = "android")]
#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".init_array")]
static pn_fontll_init: extern "C" fn() = pn_fontll_attach;

// The native contention test checks that Finalize actually retires the slot.
#[unsafe(no_mangle)]
extern "C" fn pn_fontll_has(engine: Ptr) -> bool {
    let state = STATE.lock().unwrap();
    state.table.engines[..state.table.n as usize]
        .iter()
        .any(|e| e.engine == engine as u64)
}

fn font_orig(name: &CStr) -> FontFn {
    let ptr = unsafe { guest_sym(name.as_ptr()) };
    if ptr.is_null() {
        log(format_args!(
            "FATAL {} not found in the guest",
            name.to_string_lossy()
        ));
        std::process::abort();
    }
    // SAFETY: these SDK members use only x0..x7 and return through x0.
    unsafe { std::mem::transmute::<Ptr, FontFn>(ptr) }
}

#[repr(C)]
struct Entry {
    name: *const c_char,
    function: FontFn,
    why: *const c_char,
}
// SAFETY: both strings are static and the function pointer never changes.
unsafe impl Sync for Entry {}

// A separate local static in each expansion caches that member's guest address.
macro_rules! font_call {
    ($name:literal, $what:literal, $finalized:literal) => {{
        unsafe extern "C" fn call(
            engine: Ptr, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64,
        ) -> u64 {
            static ORIGINAL: OnceLock<FontFn> = OnceLock::new();
            let original = ORIGINAL.get_or_init(|| font_orig($name));
            let slot = font_enter(engine, $what);
            let result = unsafe { original(engine, a, b, c, d, e, f, g) };
            font_leave(slot, $finalized);
            result
        }
        Entry {
            name: $name.as_ptr(),
            function: call,
            why: c"one thread at a time in a font engine, as a Horizon core keeps it (hle_fontll.c); the engine itself stays in the SDK".as_ptr(),
        }
    }};
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_fontll_force: [Entry; 23] = [
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine8FinalizeEv",
        c"Finalize",
        true
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine14GetFontMetricsEPNS0_7MetricsE",
        c"GetFontMetrics",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine7SetFontEPc",
        c"SetFont",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine8SetScaleEiiii",
        c"SetScale",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine13SetBoldWeightEi",
        c"SetBoldWeight",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine15SetOutlineWidthEt",
        c"SetOutlineWidth",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine8SetFlagsENS1_5FlagsE",
        c"SetFlags",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine11SetAutoHintEb",
        c"SetAutoHint",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine10GetAdvanceEPsS2_PiS3_jt",
        c"GetAdvance",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine10GetKerningEPiS2_jj",
        c"GetKerning",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine22CheckTtfKernTableExistEv",
        c"CheckTtfKernTableExist",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine15CheckGlyphExistEj",
        c"CheckGlyphExist",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine15AcquireGlyphmapEjt",
        c"AcquireGlyphmap",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine13ReleasesGlyphEPv",
        c"ReleasesGlyph",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine8GetErrorEv",
        c"GetError",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine25InitializeOtfKerningTableEPFPvmmS2_ES2_",
        c"InitKerning",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine25InitializeOtfKerningTableEPFPvmmS2_ES2_b",
        c"InitKerningB",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine17AcquireOtfKerningEPKNS0_15OtfKerningTableEjjj",
        c"AcquireOtfKerning",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine22AcquireOtfKerningFirstEPKNS0_15OtfKerningTableEjj",
        c"AcquireOtfKerningFirst",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine21AcquireOtfKerningLastEPKNS0_15OtfKerningTableEjj",
        c"AcquireOtfKerningLast",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine20AcquireRawOtfKerningEPKNS0_15OtfKerningTableEjj",
        c"AcquireRawOtfKerning",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine25AcquireRawOtfKerningFirstEPKNS0_15OtfKerningTableEj",
        c"AcquireRawOtfKerningFirst",
        false
    ),
    font_call!(
        c"_ZN2nn6fontll18ScalableFontEngine24AcquireRawOtfKerningLastEPKNS0_15OtfKerningTableEj",
        c"AcquireRawOtfKerningLast",
        false
    ),
];
