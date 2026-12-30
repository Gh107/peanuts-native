// SPDX-License-Identifier: GPL-3.0-only
//! The game's memory as a cheat reaches it.
//!
//! What an access reaches follows the kernel's debug rule as the reference has it (`peanuts-docs/reference/cheats.md`, "Memory regions"),
//! restricted to the game's own memory: a read any page the guest address block or a module maps, a write main, the opened heap, another module's
//! data and any other mapped guest page, never another module's code nor the host's key page. A failed access (an unmapped page: a pointer the
//! game has not set yet, a loading screen) is ignored as on a Switch: a load leaves the register as it was, a conditional compares against 0, a
//! store writes nothing, and the cheat stays on and retries next pass.

use super::super::module::{Module, modules};
use super::code::Code;
use super::{State, debug};
use crate::cheat_vm::Memory;
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ops::Range;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

unsafe extern "C" {
    // hle_svc.c: the guest's heap, its alias region and the reserved block they are in
    fn dm_guest_heap_range(base: *mut u64, open: *mut usize);
    fn dm_guest_heap_read(address: u64, out: *mut c_void, n: usize) -> c_int;
    fn dm_guest_heap_write(address: u64, from: *const c_void, n: usize) -> c_int;
    fn dm_guest_alias_range(base: *mut u64, size: *mut usize);
    safe fn dm_guest_as_contains(address: usize) -> c_int;
    fn svc_guest_range(base: *mut *mut u8, size: *mut usize);
    /// `crash.c`: a write to the game's memory is coming, which the graphics layer's dirty tracking must see.
    safe fn dm_guest_write_prepare(address: usize, n: usize);
    // plat_android.c: copies through the kernel, which fail instead of faulting
    fn plat_mem_read(address: u64, out: *mut c_void, n: usize) -> c_int;
    fn plat_mem_write(address: u64, from: *const c_void, n: usize) -> c_int;
    /// `loader.c`: the folder main and its tables were loaded from.
    fn dm_main_dir() -> *const c_char;
}

/// The heap's base and how much of it the game has opened, 0 for none.
fn heap() -> (u64, u64) {
    let (mut base, mut open) = (0, 0);
    // SAFETY: two outputs.
    unsafe { dm_guest_heap_range(&mut base, &mut open) };
    (base, open as u64)
}

fn block() -> u64 {
    let (mut base, mut size) = (null_mut(), 0);
    // SAFETY: two outputs.
    unsafe { svc_guest_range(&mut base, &mut size) };
    base as u64
}

pub fn page_size() -> u64 {
    // SAFETY: asks a number.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 }
}

/// Where a guest range lies, the kinds in the order they are tried.
enum Place {
    /// main's mapped image: read directly, the loader's protections never change after load.
    Main,
    /// Another module (an NSO of the profile, an NRO): mapped for the process's lifetime like main, read directly; only its data and bss are
    /// written.
    Module(&'static Module),
    /// The currently opened heap: read and written under hle_svc.c's g_map_lock, so a concurrent SetHeapSize cannot take the span away under
    /// the copy.
    Heap,
    /// Any other page of the reserved guest address block: thread stacks, the alias region's virtual address memory (MapPhysicalMemory),
    /// MapMemory'd pages. The game maps and unmaps these while a pass runs, so the copies go through the kernel, which fails on a page gone
    /// PROT_NONE in between.
    Guest,
}

fn inside(module: &Module, address: u64, n: u64) -> bool {
    let (base, size) = (module.base as u64, module.size as u64);
    address >= base && address - base < size && n <= size - (address - base)
}

/// The rewriter's list of main's text words whose instructions no longer run as the file has them (patch_nso.py `<name>.changed.tsv`: the words it
/// changed, the windows and spin waits whose copies run instead), as sorted runs of image offsets. `None`: no list beside the modules (an older
/// rewriter's output) or one of another build, and then no text word can be shown to be the game's own.
fn changed(main: &Module) -> Option<&'static [Range<u64>]> {
    static RUNS: OnceLock<Option<Vec<Range<u64>>>> = OnceLock::new();
    RUNS.get_or_init(|| read_changed(main)).as_deref()
}

fn read_changed(main: &Module) -> Option<Vec<Range<u64>>> {
    // SAFETY: a C string that stays.
    let dir = unsafe { CStr::from_ptr(dm_main_dir()) }.to_string_lossy();
    let path = format!("{dir}/main.changed.tsv");
    let Ok(text) = std::fs::read(&path) else {
        log(format_args!(
            "[RED] cheats: no {path} (the modules come from an older rewriter): code writes are refused; rewrite them with packer/patch_nso.py"
        ));
        return None;
    };
    let text = String::from_utf8_lossy(&text);
    let mut build = "";
    let mut runs = Vec::new();
    let number = |s: &str| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok();
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("#"), Some("BUILD_ID"), Some(id)) => build = id,
            (Some(at), Some(n), _) => {
                if let (Some(at), Some(n)) = (number(at), number(n)) {
                    runs.push(at..at + n);
                }
            }
            _ => {}
        }
    }
    let own = main.build_id().to_string_lossy();
    if !build.eq_ignore_ascii_case(&own) {
        log(format_args!(
            "[RED] cheats: {path} is for build {build}, not main's {own}: code writes are refused"
        ));
        return None;
    }
    log(format_args!(
        "cheats: {} runs of text words the rewriter changed or moved (code writes into them are refused)",
        runs.len()
    ));
    Some(runs)
}

/// The list is read once, when a cheat file is first picked.
pub fn load_changed(main: &Module) {
    changed(main);
}

/// The game's memory for one cheat's run.
pub struct Access<'a> {
    pub main: &'static Module,
    pub code: &'a mut Code,
    /// The cheat's place in the list, and its state.
    pub index: usize,
    pub cheat: &'a mut State,
}

impl Access<'_> {
    fn place(&self, address: u64, n: u64) -> Option<Place> {
        if n == 0 || address.checked_add(n).is_none() {
            return None;
        }
        if inside(self.main, address, n) {
            return Some(Place::Main);
        }
        let mut others = modules()
            .iter()
            .filter(|m| !std::ptr::eq(*m, self.main) && !m.base.is_null());
        if let Some(module) = others.find(|m| inside(m, address, n)) {
            return Some(Place::Module(module));
        }
        let (base, open) = heap();
        if base != 0 && address >= base && address - base < open && n <= open - (address - base) {
            return Some(Place::Heap);
        }
        let in_block = |a: u64| dm_guest_as_contains(a as usize) != 0;
        (in_block(address) && in_block(address + n - 1)).then_some(Place::Guest)
    }

    /// The end of main's text, to its last page: the loader seals it to 16 KB on every platform, a 4 KB phone too.
    fn text_end(&self) -> u64 {
        self.main.text_end.next_multiple_of(page_size().max(0x4000))
    }

    /// Whether a write into main's image may go through. Only the Switch's own image is a cheat's: text, read-only data, data and bss; the key page,
    /// the frame step page and the patch areas are the host's. A write into the text must not touch a word the rewriter changed or moved: the
    /// cheat's instruction there would undo a site (an SVC, a TLS register read, a lock acquire made ldaxr), most often through an on / off
    /// pair's restore of the Switch's original word, or would never run (its copy in the patch area runs instead).
    fn may_write_main(&mut self, address: u64, n: u64) -> bool {
        let at = address - self.main.base as u64;
        if at + n > self.main.key_page_off {
            self.cheat.stop(format_args!(
                "write at main+{at:#X} is past the game's image (the host's key page and patch area)"
            ));
            return false;
        }
        if at >= self.text_end() {
            return true;
        }
        let Some(runs) = changed(self.main) else {
            self.cheat.stop(format_args!(
                "code write refused: no rewriter list of changed words (main.changed.tsv) for this build"
            ));
            return false;
        };
        let first = &runs[runs.partition_point(|r| r.end <= at)..];
        if let Some(hit) = first.first().filter(|r| r.start < at + n) {
            self.cheat.stop(format_args!(
                "writes main+{at:#X}, which the rewriter changed or moved (main+{:#X}..+{:#X})",
                hit.start, hit.end
            ));
            return false;
        }
        true
    }

    /// The base of a memory region, by the reference's table: 0 main, 1 heap, 2 alias, 3 aslr, 4 an absolute address, 5 to F main. A cheat that names
    /// the heap before the game's first SetHeapSize waits (logged once), instead of resolving against 0: one turned on from `<build>.enabled` at
    /// launch runs as soon as the game opens its heap.
    pub fn base(&mut self, region: u32) -> Option<u64> {
        match region {
            1 => {
                let (base, open) = heap();
                if base != 0 && open != 0 {
                    return Some(base);
                }
                if !std::mem::replace(&mut self.cheat.waited_for_heap, true) {
                    log(format_args!(
                        "cheats: \"{}\" waits for the game's heap (region 1 has no span opened yet)",
                        self.cheat.shown()
                    ));
                }
                None
            }
            2 => {
                // Its base must agree with the block's partition (alias = block + 256 MB in hle_svc.c mem_init_once)
                static WARNED: AtomicBool = AtomicBool::new(false);
                let (mut alias, block) = (0, block());
                // SAFETY: an output; no size is asked for.
                unsafe { dm_guest_alias_range(&mut alias, null_mut()) };
                if alias == 0 || block == 0 {
                    return None; // not reserved yet: the idle thread passes from start-up, before mem_init
                }
                if alias == block + 0x1000_0000 {
                    return Some(alias);
                }
                if !WARNED.swap(true, SeqCst) {
                    log(format_args!(
                        "[RED] cheat \"{}\": region 2 (alias) refused: its base {alias:#x} is not the guest block {block:#x} + 256 MB (hle_svc.c mem_init_once changed its partition)",
                        self.cheat.shown()
                    ));
                }
                None
            }
            3 => Some(block()).filter(|&b| b != 0),
            4 => Some(0),
            _ => Some(self.main.base as u64),
        }
    }
}

/// The reference's ReadCheatProcessMemoryUnsafe and WriteCheatProcessMemoryUnsafe: values of up to 8 bytes, little-endian. The guest address is logged
/// as the VM computes it, which is what the player reads in the cheat file's own terms.
impl Memory for Access<'_> {
    fn region(&mut self, region: u32) -> Option<u64> {
        self.base(region)
    }

    fn read(&mut self, address: u64, len: u32) -> Option<u64> {
        let (mut value, n) = (0u64, len as usize);
        let out = (&raw mut value).cast::<c_void>();
        // SAFETY: at most the value's 8 bytes. What is copied directly is mapped for the process's lifetime, the rest refuses what is not there.
        let done = match self.place(address, len.into()) {
            Some(Place::Main | Place::Module(_)) => unsafe {
                out.copy_from_nonoverlapping(address as usize as *const c_void, n);
                true
            },
            Some(Place::Heap) => unsafe { dm_guest_heap_read(address, out, n) == 0 },
            Some(Place::Guest) => unsafe { plat_mem_read(address, out, n) == 0 },
            None => false,
        };
        if !done {
            self.cheat.missed("read", address, "not mapped");
            return None;
        }
        if inside(self.main, address, len.into()) {
            self.code.read(address, len, &mut value); // the words this pass queued for main's code read as written
        }
        Some(value)
    }

    fn write(&mut self, address: u64, len: u32, value: u64) {
        let n = u64::from(len);
        let Some(place) = self.place(address, n) else {
            self.cheat.missed("write", address, "not mapped");
            return;
        };
        let kind = match place {
            Place::Module(module) => {
                // Only what the loader mapped writable (loader.c map_image). Refused: the code and read-only data before the data, the key page, and
                // the patch area, which lies after the key page up to the image's end, its first page rounded down as it was sealed
                let at = address - module.base as u64;
                let key = module.key_page_off..module.key_page_off + module.key_page_size;
                let patch = u64::try_from(module.patch_off)
                    .map_or(module.size as u64, |p| p & !(page_size() - 1));
                if at < module.data_off || (at < key.end && at + n > key.start) || at + n > patch {
                    let why = format!(
                        "code, read-only data, key page or patch area of module {}",
                        module.name().to_string_lossy()
                    );
                    self.cheat.missed("write", address, &why);
                    return;
                }
                module.name().to_string_lossy()
            }
            Place::Main if !self.may_write_main(address, n) => return,
            Place::Main => "main NSO".into(),
            Place::Heap => "heap".into(),
            Place::Guest => "guest page".into(),
        };
        if debug() {
            log(format_args!(
                "cheat \"{}\": write {len} bytes of {value:#x} at guest address {address:#x} ({kind})",
                self.cheat.shown()
            ));
        }
        let from = (&raw const value).cast::<c_void>();
        if matches!(place, Place::Main) && address - (self.main.base as u64) < self.text_end() {
            self.code.write(self.index, self.cheat, address, len, value);
            return;
        }
        // SAFETY: at most the value's 8 bytes. What is copied directly is mapped writable for the process's lifetime.
        let done = match place {
            Place::Heap => unsafe { dm_guest_heap_write(address, from, len as usize) == 0 },
            _ => {
                dm_guest_write_prepare(address as usize, len as usize);
                if matches!(place, Place::Guest) {
                    unsafe { plat_mem_write(address, from, len as usize) == 0 }
                } else {
                    unsafe {
                        (address as usize as *mut c_void)
                            .copy_from_nonoverlapping(from, len as usize)
                    };
                    true
                }
            }
        };
        if !done {
            self.cheat
                .missed("write", address, "page not mapped writable");
        }
    }
}
