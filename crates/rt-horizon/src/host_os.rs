// SPDX-License-Identifier: GPL-3.0-only
//! What the host gives every module of the game beside the services: what its imports bind to ([`imports`]), the gates in the
//! place of its SVCs ([`gates`]), the guest object table ([`objmap`]), the clocks and the suspended application
//! ([`guest_clock`]), the entropy ([`entropy`]), the environment ([`game_env`]) and the hardware Opus decoders ([`opus`]).
//!
//! It calls back into the C host, and C calls it by the names `dm.h` declares. Only the Android host holds it: the host
//! tests bring clocks and tables of their own under the same names. The feature `c-host` links it for the comparison with
//! the C it was ported from (`tests/test_host_os_old_c.py`), and `c-services` the services, which are the rest of the modules
//! here (`tests/test_services_old_c.py`, `engine/host/tests`). With `c-imports` they have the real imports and gates too.

/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod account;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod amiibo;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod applet;
#[cfg(target_os = "android")]
mod audio_device;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod audio_out;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod audio_renderer;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod cheats;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod codec_video;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod coop;
mod entropy;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod fps_lock;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod friends;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod fs;
mod game_env;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod game_log;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod glslc;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-imports"))]
mod gates;
#[cfg(any(target_os = "android", feature = "c-host"))]
mod guest_clock;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod hid;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-imports"))]
mod imports;
#[cfg(any(target_os = "android", feature = "c-services"))]
mod launcher;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod libc_table;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod lifecycle;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod mii;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod misc;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod module;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod movie;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media", feature = "c-services"))]
#[cfg_attr(not(any(target_os = "android", feature = "c-media")), allow(dead_code))]
mod native;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod net;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod nfp;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod nv;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod nvdrv;
mod objmap;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod oe;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod offline;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-opus"))]
mod opus;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod pl;
#[cfg(any(target_os = "android", feature = "c-services"))]
mod profile;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod ro;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod sched;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod sdkinit;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod sf;
/// cbindgen:ignore
#[cfg(all(feature = "c-services", not(target_os = "android")))]
mod stand_ins;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod swkbd;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod system;
/// cbindgen:ignore
#[cfg(all(test, any(target_os = "android", feature = "c-media")))]
pub(crate) mod test_host;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod time;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod touch;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod vi;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-services"))]
mod vsync;

#[cfg(any(target_os = "android", feature = "c-services"))]
use applet::Applet;
#[cfg(any(target_os = "android", feature = "c-host"))]
use std::ffi::c_int;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Mutex, MutexGuard, PoisonError};

unsafe extern "C" {
    fn guest_sym(name: *const c_char) -> *mut c_void;
}

#[cfg(any(target_os = "android", feature = "c-host"))]
unsafe extern "C" {
    /// `plat.h`: the monotonic clock in its own unit.
    safe fn plat_abs_time() -> u64;
    fn plat_timebase(timebase: *mut guest_clock::Timebase);
    /// `crash.c`: the stall watchdog sees a present.
    safe fn crash_watch_frame();
    /// `loader.c`: whether the SDK was built for the Switch 2.
    safe fn dm_sdk_ounce() -> c_int;
    // hle_thread.c
    safe fn dm_guest_clock_advanced();
    safe fn pn_in_host_work() -> c_int;
    safe fn dm_is_guest_thread() -> c_int;
}

/// `hle_ent` of `hle.h`: what an import no module defines binds to.
#[repr(C)]
struct HleEntry {
    name: *const c_char,
    function: *const c_void,
}

/// `hle_force_ent` of `hle.h`: what every reference to a name binds to, whatever the modules define.
#[repr(C)]
struct ForceEntry {
    name: *const c_char,
    function: *const c_void,
    why: *const c_char,
}

/// What `HLE_FORCE_BIG` of `hle.h` registers: a stub that runs the hook on this thread's big host stack (`rt-scheduler`
/// `big_stack.rs`), with up to eight register arguments and two more on the stack. For a hook that logs or needs room: a game's
/// thread can have 4 KB (The Witcher 3). On a computer it is the hook itself, but for arm64 Linux, where the entry has its test
/// (`tests/native/t_net_bigstack.c`).
#[cfg(any(
    target_os = "android",
    feature = "c-media",
    feature = "c-opus",
    feature = "c-services"
))]
macro_rules! on_big_stack {
    ($($stub:ident $symbol:literal $hook:path;)*) => {$(
        #[cfg(any(target_os = "android", all(target_os = "linux", target_arch = "aarch64")))]
        std::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".hidden ", $symbol),
            concat!(".globl ", $symbol),
            concat!($symbol, ":"),
            "adrp x16, {hook}",
            "add x16, x16, :lo12:{hook}",
            "b dm_bigstack_enter",
            hook = sym $hook,
        );
        #[cfg(any(target_os = "android", all(target_os = "linux", target_arch = "aarch64")))]
        unsafe extern "C" {
            #[link_name = $symbol]
            fn $stub();
        }
        #[cfg(not(any(target_os = "android", all(target_os = "linux", target_arch = "aarch64"))))]
        use $hook as $stub;
    )*};
}
#[cfg(any(
    target_os = "android",
    feature = "c-media",
    feature = "c-opus",
    feature = "c-services"
))]
use on_big_stack;

/// Hooks that want the address the game called from, for the log: a stub each, which hands it over in the register after the hook's own
/// arguments. Off Android the hook itself, whose caller passes the address.
#[cfg(any(target_os = "android", feature = "c-media"))]
macro_rules! from_call_site {
    ($($stub:ident $symbol:literal $hook:ident $register:literal;)*) => {$(
        #[cfg(target_os = "android")]
        std::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".hidden ", $symbol),
            concat!(".globl ", $symbol),
            concat!($symbol, ":"),
            concat!("mov ", $register, ", x30"),
            "b {hook}",
            hook = sym $hook,
        );
        #[cfg(target_os = "android")]
        unsafe extern "C" {
            #[link_name = $symbol]
            fn $stub();
        }
        #[cfg(not(target_os = "android"))]
        use $hook as $stub;
    )*};
}
#[cfg(any(target_os = "android", feature = "c-media"))]
use from_call_site;

/// [`from_call_site`] for a hook that runs on this thread's big host stack ([`on_big_stack`]).
#[cfg(any(target_os = "android", feature = "c-media"))]
macro_rules! from_call_site_on_big_stack {
    ($($stub:ident $symbol:literal $hook:ident $register:literal;)*) => {$(
        #[cfg(target_os = "android")]
        std::arch::global_asm!(
            ".text",
            ".p2align 2",
            concat!(".hidden ", $symbol),
            concat!(".globl ", $symbol),
            concat!($symbol, ":"),
            concat!("mov ", $register, ", x30"),
            "adrp x16, {hook}",
            "add x16, x16, :lo12:{hook}",
            "b dm_bigstack_enter",
            hook = sym $hook,
        );
        #[cfg(target_os = "android")]
        unsafe extern "C" {
            #[link_name = $symbol]
            fn $stub();
        }
        #[cfg(not(target_os = "android"))]
        use $hook as $stub;
    )*};
}
#[cfg(any(target_os = "android", feature = "c-media"))]
use from_call_site_on_big_stack;

#[cfg(any(
    target_os = "android",
    feature = "c-media",
    feature = "c-opus",
    feature = "c-services"
))]
const fn takeover(name: &'static CStr, why: &'static CStr, function: *const c_void) -> ForceEntry {
    ForceEntry {
        name: name.as_ptr(),
        function,
        why: why.as_ptr(),
    }
}

/// A table of hooks (`HLE_FORCE`), by the names the game's modules import and with the reason of each. The loader reads the
/// section as an array (`plat.h` `plat_table`); the host links with `-u <table>`, which takes the module out of the archive.
#[cfg(any(target_os = "android", feature = "c-media", feature = "c-services"))]
macro_rules! takeovers {
    ($table:ident: $($name:literal => $hook:path, $why:literal;)*) => {
        #[unsafe(no_mangle)]
        #[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
        #[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swforce"))]
        pub(super) static $table: [crate::host_os::ForceEntry; [$($name),*].len()] =
            [$(crate::host_os::takeover($name, $why, $hook as *const std::ffi::c_void)),*];
    };
}
#[cfg(any(target_os = "android", feature = "c-media", feature = "c-services"))]
use takeovers;

#[cfg(any(
    target_os = "android",
    feature = "c-media",
    feature = "c-opus",
    feature = "c-services"
))]
fn die(why: std::fmt::Arguments) -> ! {
    rt_config::log::log(format_args!("FATAL {why}"));
    std::process::abort();
}

/// A C string for the log, `(null)` for none.
#[cfg(any(target_os = "android", feature = "c-media", feature = "c-services"))]
#[derive(Clone, Copy)]
struct Text(*const c_char);

#[cfg(any(target_os = "android", feature = "c-media", feature = "c-services"))]
impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.0.is_null() {
            return f.write_str("(null)");
        }
        // SAFETY: a C string, by those who make one.
        f.pad(&unsafe { CStr::from_ptr(self.0) }.to_string_lossy())
    }
}

/// The bytes of a C string, at most `max` of them.
///
/// # Safety
/// `text` ends with a 0 or has `max` bytes.
#[cfg(any(target_os = "android", feature = "c-services"))]
unsafe fn cut(text: *const c_char, max: usize) -> Vec<u8> {
    // SAFETY: the caller's contract; nothing is read after a 0.
    let bytes = (0..max).map(|i| unsafe { text.add(i).cast::<u8>().read() });
    bytes.take_while(|c| *c != 0).collect()
}

// SAFETY: literals and functions, never written.
unsafe impl Sync for HleEntry {}
// SAFETY: as above.
unsafe impl Sync for ForceEntry {}

// The loader reads both sections as arrays (plat.h plat_table), next to the entries of the C files.
#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swhle"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swhle"))]
static IMPORTS: [HleEntry; 1] = [HleEntry {
    name: c"getentropy".as_ptr(),
    function: entropy::getentropy as *const c_void,
}];

#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swforce"))]
static TAKEOVERS: [ForceEntry; 2] = [
    // The SDK's own getentropy fills through this one, which opens the csrng service: InitializeCsrng, sm::Initialize, and
    // the game aborted there (Unicorn Overlord, SDK 16.2.4: std::random_device at nnMain; Pokémon Legends: Z-A, SDK 19,
    // calls it first thing in nnMain). The call goes through the sdk's PLT, so the takeover reaches it.
    ForceEntry {
        name: c"_ZN2nn6crypto36GenerateCryptographicallyRandomBytesEPvm".as_ptr(),
        function: entropy::csrng_bytes as *const c_void,
        why: c"csrng service; host entropy (the getentropy stream)".as_ptr(),
    },
    ForceEntry {
        name: c"getenv".as_ptr(),
        function: game_env::guest_getenv as *const c_void,
        why: c"the game profile's game_env answers its names; the SDK's own getenv (an empty environ on Horizon) the rest"
            .as_ptr(),
    },
];

/// Called before the modules are loaded, with the profile's `game_env`, the title, as a number and as text, and `romfs_substitute`, the
/// other files for damaged ones of the RomFS.
///
/// C has to call something of this file: that takes it out of the archive, and the two tables above with it.
///
/// # Safety
/// C strings that stay valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_host_os_init(
    profile_env: *const c_char,
    program: u64,
    title: *const c_char,
    romfs_subst: *const c_char,
) {
    game_env::set_profile(profile_env);
    #[cfg(any(target_os = "android", feature = "c-services"))]
    // SAFETY: the caller's contract.
    unsafe {
        fs::set_profile(program, title, romfs_subst);
    }
    #[cfg(not(any(target_os = "android", feature = "c-services")))]
    let _ = (program, title, romfs_subst);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// rt-multiplayer's online/force.rs consults this separate table only when online. The ordinary swforce entry
// must remain available for every other service and for offline play.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "pnforce")]
/// cbindgen:ignore
static pn_npns_force: ForceEntry = ForceEntry {
    name: crate::npns::CONNECT.as_ptr(),
    function: crate::npns::connect as *const c_void,
    why: c"online: npns:u, push notifications that never arrive".as_ptr(),
};
