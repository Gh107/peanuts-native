// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_ro.c.
//! nn::ro, the modules (NRO) a game loads at run time. On a console it connects to the ldr:ro service; the host has none, and the SDK's
//! Initialize as it is reads a null session in InitializeWithPortName and crashes (Engage).
//!
//! Engage (Unity) imports 8 ro interfaces but its RomFS has no .nro / .nrr: at startup it only calls Initialize, and symbol lookups go
//! through LookupSymbol. Super Smash Bros. Ultimate loads its fighters' code as NROs (98 in data.arc, registered by .nrr/cross2_*.nrr). The
//! service's only part in the SDK's LoadModule is mapping the image (SDK 8.2.1 LoadModuleInternal, sdk+0x347460: ldr:ro LoadNro; then the SDK
//! zeroes bss, relocates through rtld's module lists, calls the module's init and binds the earlier modules' variables). The host replaces
//! rtld, so it takes over the whole call: the NROs were rewritten offline and mapped at start (`loader.c` "NRO modules"); LoadModule finds the
//! one whose SHA-256 is the image's (what the NRR registers), relocates it against the modules loaded now and calls its DT_INIT, as the SDK
//! does. The image and buffer the game passes stay unused (on Horizon they become the module's memory; the game keeps them until
//! UnloadModule).
//!
//! Only success matters for the failures: the game checks IsSuccess only, so a failure is a value that is not zero under the ro module
//! number 22.

use super::{Text, guest_sym, lock, takeovers};
use crate::eos::pn_hz_eos_defined;
use crate::nro::{PnNro, nro_find};
use rt_config::log::{Hex, log};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering::Relaxed};

const OK: u32 = 0;
const FAIL: u32 = 22 | 1 << 9;
/// The SDK's result for an image without NRO0 (sdk+0x3471e8).
const NOT_NRO: u32 = 0x816;
/// LookupNextSymbol's for a name nothing defines.
const NO_NEXT: u32 = 0xa16;

/// A module of `loader.c` (`module_t`), which it owns.
type Module = *mut c_void;

unsafe extern "C" {
    safe fn dm_thread_service_connect();
    fn plat_sha256(data: *const c_void, n: usize, out: *mut u8);
    /// `imports.rs`: whether the offline Epic Online Services stand-in answers (`eos.rs`; `DM_EOS_STANDIN`).
    safe fn eos_standin_on() -> c_int;
    // loader.c
    fn guest_sym_next(caller: *const c_void, name: *const c_char) -> *mut c_void;
    fn module_sym(module: Module, name: *const c_char) -> *mut c_void;
    /// What an import of the name binds to when no module defines it.
    fn nro_import_stub(name: *const c_char) -> *mut c_void;
    /// Whether the pack left this NRO out: an online SDK.
    fn nro_refused(sha256: *const u8) -> c_int;
    fn nro_load(module: Module);
    fn nro_unload(module: Module);
}

/// Held over a load and an unload, as the SDK holds g_RoLock.
static LOADING: Mutex<()> = Mutex::new(());
/// The NROs that are loaded.
static LOADED: Mutex<Vec<PnNro>> = Mutex::new(Vec::new());

/// The stand-in for the online SDK: a LoadModule of it succeeds without loading it, and the game's handle points here.
static EOS: AtomicU8 = AtomicU8::new(0);
/// The handles of the stand-in the game holds.
static EOS_LOADS: AtomicI32 = AtomicI32::new(0);

fn eos_module() -> *mut c_void {
    EOS.as_ptr().cast()
}

/// nn::ro::Module as the SDK fills it (LoadModuleInternal). `module` is a RoModule inside the NRO on Horizon, the host's own here; `state` 1
/// is loaded.
#[repr(C)]
struct Handle {
    module: *mut c_void,
    state: u32,
    reserved: u32,
    image: *const c_void,
    buffer: *mut c_void,
}
const _: () = assert!(size_of::<Handle>() == 0x20);

/// The loaded NRO of a handle.
fn loaded(handle: Option<&Handle>) -> Option<PnNro> {
    let handle = handle.filter(|h| h.state == 1)?;
    let all = lock(&LOADED);
    all.iter().find(|n| n.module == handle.module).copied()
}

fn is_eos(handle: Option<&Handle>) -> bool {
    handle.is_some_and(|h| h.module == eos_module() && h.state == 1)
}

/// The first `lines` calls are logged.
fn told(count: &AtomicU32, lines: u32) -> bool {
    count.fetch_add(1, Relaxed) >= lines
}

extern "C" fn initialize() -> u32 {
    log(format_args!("init takeover: ro::Initialize (no-op)"));
    dm_thread_service_connect();
    OK
}

/// SDK 19's lookup at run time (NBA 2K26's interceptor init): it installs rtld's lookup pointer, and the host replaces rtld.
extern "C" fn initialize_for_runtime() {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.swap(true, Relaxed) {
        log(format_args!(
            "init takeover: ro::InitializeForRuntime (no-op)"
        ));
    }
}

/// The definition after the module of `caller`, the address the call returns to.
unsafe extern "C" fn next_symbol(
    out: *mut *mut c_void,
    name: *const c_char,
    caller: *const c_void,
) -> u32 {
    static LINES: AtomicU32 = AtomicU32::new(0);
    static RED: AtomicBool = AtomicBool::new(false);
    let found = if name.is_null() {
        null_mut()
    } else {
        // SAFETY: the game's name.
        unsafe { guest_sym_next(caller, name) }
    };
    if !told(&LINES, 40) {
        log(format_args!(
            "ro::LookupNextSymbol {} → {found:p}",
            Text(name)
        ));
    }
    if found.is_null() {
        if !RED.swap(true, Relaxed) {
            log(format_args!(
                "[RED] ro::LookupNextSymbol cannot find {} (first case)",
                Text(name)
            ));
        }
        return NO_NEXT;
    }
    // SAFETY: the game's result.
    unsafe { give(out, found) }
}

// next_symbol with the return address as a third argument, which the game's call does not have.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".text",
    ".p2align 2",
    ".hidden pn_ro_next_symbol",
    ".globl pn_ro_next_symbol",
    "pn_ro_next_symbol:",
    "mov x2, x30",
    "b {next}",
    next = sym next_symbol,
);
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".text",
    ".hidden pn_ro_next_symbol",
    ".globl pn_ro_next_symbol",
    "pn_ro_next_symbol:",
    "mov rdx, [rsp]",
    "jmp {next}",
    next = sym next_symbol,
);
unsafe extern "C" {
    fn pn_ro_next_symbol();
}

/// Success with a symbol.
///
/// # Safety
/// `out` is null or the game's.
unsafe fn give(out: *mut *mut c_void, symbol: *mut c_void) -> u32 {
    if !out.is_null() {
        // SAFETY: the caller's contract.
        unsafe { *out = symbol };
    }
    OK
}

unsafe extern "C" fn symbol(out: *mut *mut c_void, name: *const c_char) -> u32 {
    static LINES: AtomicU32 = AtomicU32::new(0);
    static RED: AtomicBool = AtomicBool::new(false);
    // SAFETY: the game's name; while the game holds the stand-in, that "defines" the SDK's EOS_* functions, its stubs.
    let found = unsafe {
        let own = if name.is_null() {
            null_mut()
        } else {
            guest_sym(name)
        };
        if own.is_null() && EOS_LOADS.load(Relaxed) > 0 && pn_hz_eos_defined(name) {
            nro_import_stub(name)
        } else {
            own
        }
    };
    if !told(&LINES, 40) {
        log(format_args!("ro::LookupSymbol {} → {found:p}", Text(name)));
    }
    if found.is_null() {
        if !RED.swap(true, Relaxed) {
            log(format_args!(
                "[RED] ro::LookupSymbol cannot find {} (first case)",
                Text(name)
            ));
        }
        return FAIL;
    }
    // SAFETY: the game's result.
    unsafe { give(out, found) }
}

unsafe extern "C" fn module_symbol(
    out: *mut *mut c_void,
    handle: *const Handle,
    name: *const c_char,
) -> u32 {
    static LINES: AtomicU32 = AtomicU32::new(0);
    static RED: AtomicBool = AtomicBool::new(false);
    // SAFETY: the game's handle, name and result.
    unsafe {
        let handle = handle.as_ref();
        if is_eos(handle) {
            // its EOS_* functions are the stubs the stand-in answers; any other name is not defined
            if !pn_hz_eos_defined(name) {
                return FAIL;
            }
            let stub = nro_import_stub(name);
            return if stub.is_null() {
                FAIL
            } else {
                give(out, stub)
            };
        }
        let nro = loaded(handle);
        let found = match nro {
            Some(nro) if !name.is_null() => module_sym(nro.module, name),
            _ => null_mut(),
        };
        if !found.is_null() {
            return give(out, found);
        }
        // A name the loaded module does not define fails on Horizon too (ldr:ro's not-found result), and games probe for one: Portal's Source
        // engine asks each module for BuiltDebug, which only its debug builds define. Only a module the host does not know is wrong
        if nro.is_some() {
            if !told(&LINES, 8) {
                log(format_args!(
                    "ro::LookupModuleSymbol {}: not defined in that module (failure, as on Horizon)",
                    Text(name)
                ));
            }
        } else if !RED.swap(true, Relaxed) {
            log(format_args!(
                "[RED] ro::LookupModuleSymbol {}: not a loaded module",
                Text(name)
            ));
        }
    }
    FAIL
}

/// A word of an NRO's or NRR's header.
///
/// # Safety
/// The header has it.
unsafe fn word(header: *const u8, at: usize) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { header.add(at).cast::<u32>().read_unaligned() }
}

/// # Safety
/// `image` is null or a file's start.
unsafe fn is_nro(image: *const u8) -> bool {
    // SAFETY: the caller's contract.
    !image.is_null() && unsafe { word(image, 0x10) } == u32::from_le_bytes(*b"NRO0")
}

/// As the SDK computes it (sdk+0x3471c0, no service): the bss size from the NRO header.
unsafe extern "C" fn buffer_size(out: *mut u64, image: *const u8) -> u32 {
    // SAFETY: the game's image and size.
    unsafe {
        if !is_nro(image) {
            return NOT_NRO;
        }
        if !out.is_null() {
            *out = word(image, 0x38).into();
        }
    }
    OK
}

/// What the game asked LoadModule for: its handle, the image, the buffer, and for the log the image's hash and size.
struct Request {
    handle: *mut Handle,
    image: *const u8,
    buffer: *mut c_void,
    hash: String,
    size: u32,
}

impl Request {
    /// # Safety
    /// The handle is null or the game's.
    unsafe fn fill(&self, module: *mut c_void) {
        // SAFETY: the caller's contract.
        if let Some(handle) = unsafe { self.handle.as_mut() } {
            handle.module = module;
            handle.state = 1;
            handle.image = self.image.cast();
            handle.buffer = self.buffer;
        }
    }

    /// With the stand-in on, a LoadModule of the online SDK succeeds without loading anything: the handle names the stand-in, and the
    /// game's EOS_* imports (stubs since load time) answer as the SDK would offline. The game takes the path of an SDK that loaded but has
    /// no network, not of one that failed to load.
    ///
    /// # Safety
    /// As [`Self::fill`].
    unsafe fn stand_in(&self) -> u32 {
        // SAFETY: the caller's contract.
        unsafe { self.fill(eos_module()) };
        EOS_LOADS.fetch_add(1, Relaxed);
        log(format_args!(
            "ro::LoadModule: {}… ({} bytes) is an online SDK (Epic Online Services): not loaded, the offline EOS stand-in answers its calls (DM_EOS_STANDIN=0 refuses it)",
            self.hash, self.size
        ));
        OK
    }
}

/// Finds the NRO by the image's SHA-256, relocates it against the loaded modules and calls its init. SDK 19's form has a bool after the
/// bind flag (Hades II imports only that one, for its Epic Online Services NRO).
unsafe extern "C" fn load(
    handle: *mut Handle,
    image: *const u8,
    buffer: *mut c_void,
    buffer_size: usize,
    flag: c_int,
) -> u32 {
    // SAFETY: the game's image, whose header has its size.
    let (size, sha) = unsafe {
        if !is_nro(image) {
            return NOT_NRO;
        }
        let size = word(image, 0x18);
        let mut sha = [0u8; 32];
        plat_sha256(image.cast(), size as usize, sha.as_mut_ptr());
        (size, sha)
    };
    let request = Request {
        handle,
        image,
        buffer,
        hash: sha[..8].iter().map(|b| format!("{b:02x}")).collect(),
        size,
    };
    let hash = &request.hash;
    // Online SDKs are never loaded, whatever the game (packer/nro_collect.py ONLINE_SDKS: Epic Online Services, known by its export
    // EOS_Platform_Create). Hades and Hades II load rom:/nro/EOSSDK-Switch-Shipping.nro for Epic-account cross-save (Auth, Connect,
    // PlayerDataStorage), which the host cannot serve; the real SDK would at best fail its login and at worst wait on time-outs or contact
    // Epic's servers. Refused (DM_EOS_STANDIN=0), the game's EOS_Platform_Create stays a stub, it logs "[EOS] Failed to create platform" and
    // plays offline with local saves, as before the host loaded NROs. The pack leaves such an NRO out (a "refused" row in nro.tsv); an older
    // nro.tsv that has it is caught by the export below. With the stand-in on (the default for such a game) the load succeeds instead
    // SAFETY: a hash; and the game's handle.
    unsafe {
        if eos_standin_on() != 0 && nro_refused(sha.as_ptr()) != 0 {
            return request.stand_in();
        }
        if nro_refused(sha.as_ptr()) != 0 {
            log(format_args!(
                "ro::LoadModule: refused {hash}… ({size} bytes): an online SDK (Epic Online Services), not loaded; the game plays offline"
            ));
            return FAIL;
        }
    }
    let loading = lock(&LOADING);
    let mut nro = PnNro {
        module: null_mut(),
        name: std::ptr::null(),
        base: null_mut(),
        init: 0,
        fini: 0,
        size: 0,
        loaded: false,
    };
    // SAFETY: a hash and an answer to fill.
    if unsafe { nro_find(sha.as_ptr(), &mut nro) } == 0 {
        drop(loading);
        log(format_args!(
            "[RED] ro::LoadModule: no rewritten NRO with SHA-256 {hash}… ({size} bytes): it is not in the patched modules' nro.tsv"
        ));
        return FAIL;
    }
    // SAFETY: a module of loader.c's; and the game's handle.
    if !unsafe { module_sym(nro.module, c"EOS_Platform_Create".as_ptr()) }.is_null() {
        drop(loading);
        if eos_standin_on() != 0 {
            // SAFETY: as above.
            return unsafe { request.stand_in() };
        }
        log(format_args!(
            "ro::LoadModule: refused {} ({hash}…): an online SDK (Epic Online Services), not loaded; the game plays offline",
            Text(nro.name)
        ));
        return FAIL;
    }
    if nro.loaded {
        drop(loading);
        log(format_args!(
            "[RED] ro::LoadModule: {} ({hash}…) is loaded already",
            Text(nro.name)
        ));
        return FAIL;
    }
    if nro.size != size {
        log(format_args!(
            "[RED] ro::LoadModule: {} is {size} bytes, nro.tsv says {}",
            Text(nro.name),
            nro.size
        ));
    }
    // SAFETY: as above.
    unsafe {
        nro_load(nro.module);
        lock(&LOADED).push(nro);
        request.fill(nro.module);
    }
    drop(loading);
    log(format_args!(
        "ro::LoadModule {} (SHA-256 {hash}…, {size} bytes, buffer {}, bind {}): init {}",
        Text(nro.name),
        Hex(buffer_size as u64),
        if flag & 1 != 0 { "now" } else { "lazy" },
        if nro.init != 0 { "called" } else { "none" }
    ));
    // SAFETY: as RoModule::CallInit: the module's _init, which registers it and runs its init_array.
    unsafe { run(&nro, nro.init) };
    OK
}

/// Calls a function of the module's without arguments; 0 for none.
///
/// # Safety
/// It is at that offset.
unsafe fn run(nro: &PnNro, offset: u64) {
    if offset != 0 {
        let function = nro.base.wrapping_add(offset as usize);
        // SAFETY: the caller's contract.
        unsafe { std::mem::transmute::<*mut u8, unsafe extern "C" fn()>(function)() };
    }
}

/// Initialize opened no ldr:ro session, and NRRs are not registered.
extern "C" fn nothing() {}

unsafe extern "C" fn unload(handle: *mut Handle) {
    // SAFETY: the game's handle.
    let found = unsafe { handle.as_ref() };
    if is_eos(found) {
        EOS_LOADS.fetch_sub(1, Relaxed);
        // SAFETY: as above.
        unsafe { ((*handle).state, (*handle).module) = (0, null_mut()) };
        log(format_args!("ro::UnloadModule: the offline EOS stand-in"));
        return;
    }
    let Some(nro) = loaded(found) else {
        log(format_args!(
            "[RED] ro::UnloadModule: not a loaded module ({handle:p})"
        ));
        return;
    };
    // SAFETY: as RoModule::CallFini; then a loaded module of loader.c's and the game's handle.
    unsafe {
        run(&nro, nro.fini);
        let _loading = lock(&LOADING);
        nro_unload(nro.module);
        lock(&LOADED).retain(|n| n.module != nro.module);
        ((*handle).state, (*handle).module) = (0, null_mut());
    }
}

/// The NRRs only register hashes with the service, which checks a module's hash against them at load. The host's modules are the ones the
/// NSP script found by those hashes (packer/nro_collect.py), so there is nothing to check.
unsafe extern "C" fn register(_info: *mut c_void, nrr: *const u8) -> u32 {
    static LINES: AtomicU32 = AtomicU32::new(0);
    // SAFETY: the game's NRR, whose header has where its table of hashes is and how many it has.
    let (count, refused) = unsafe {
        if nrr.is_null() || word(nrr, 0) != u32::from_le_bytes(*b"NRR0") {
            return FAIL;
        }
        // Version 1 (the byte at +5; the Switch 2's: Mario Tennis Fever) has a header 0x180 bytes longer, the same fields after it: program ID
        // +0x4b0, size +0x4b8, hash table +0x4c0, count +0x4c4
        let table = if *nrr.add(5) == 1 { 0x4c0 } else { 0x340 };
        let (at, count) = (word(nrr, table), word(nrr, table + 4));
        let hashes = (0..count).map(|i| {
            nrr.wrapping_add(at as usize)
                .wrapping_add(i.wrapping_mul(32) as usize)
        });
        (count, hashes.filter(|h| nro_refused(*h) != 0).count())
    };
    // An NRR that registers only online SDKs the host refuses (Hades and Hades II: game.nrr with the one EOS SDK hash) registers for the
    // stand-in; with DM_EOS_STANDIN=0 it fails as every registration did before the host loaded NROs, so such a game takes the path it took
    // then (it never asked for the module)
    if count != 0 && refused == count as usize {
        if eos_standin_on() != 0 {
            log(format_args!(
                "ro::RegisterModuleInfo: an NRR that registers only online SDKs ({count} hashes), registered for the offline EOS stand-in"
            ));
            return OK;
        }
        log(format_args!(
            "ro::RegisterModuleInfo: refused an NRR that registers only online SDKs ({count} hashes), as before NROs were loaded; the game plays offline"
        ));
        return FAIL;
    }
    if !told(&LINES, 20) {
        log(format_args!(
            "ro::RegisterModuleInfo: NRR with {count} hashes"
        ));
    }
    OK
}

takeovers! { pn_hle_ro_force:
    c"_ZN2nn2ro10InitializeEv" => initialize, c"connect to the ldr:ro service; the host has none, symbol lookups search the loaded modules directly";
    c"_ZN2nn2ro20InitializeForRuntimeEv" => initialize_for_runtime, c"register lookup helper with rtld; the host replaces rtld and serves symbol lookups directly";
    c"_ZN2nn2ro16LookupNextSymbolEPmPKc" => pn_ro_next_symbol, c"look up the next definition of a symbol after the caller's module (RTLD_NEXT)";
    c"_ZN2nn2ro12LookupSymbolEPmPKc" => symbol, c"look up a definition by name in the loaded modules";
    c"_ZN2nn2ro18LookupModuleSymbolEPmPKNS0_6ModuleEPKc" => module_symbol, c"look up a definition by name in one loaded NRO";
    c"_ZN2nn2ro13GetBufferSizeEPmPKv" => buffer_size, c"the bss size from the NRO header, as the SDK computes it";
    c"_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmi" => load, c"load an NRO rewritten offline (loader.c): found by the image's SHA-256, relocated against the loaded modules, its init called";
    c"_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmib" => load, c"load an NRO rewritten offline (as the form without the bool)";
    c"_ZN2nn2ro8FinalizeEv" => nothing, c"Initialize opened no ldr:ro session";
    c"_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE" => unload, c"unload an NRO: its fini, then out of the symbol lookups";
    c"_ZN2nn2ro18RegisterModuleInfoEPNS0_16RegistrationInfoEPKv" => register, c"register an NRR: nothing to check, the host's NROs were collected by its hashes";
    c"_ZN2nn2ro20UnregisterModuleInfoEPNS0_16RegistrationInfoE" => nothing, c"NRRs are not registered";
}
