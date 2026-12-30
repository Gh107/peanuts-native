// SPDX-License-Identifier: GPL-3.0-only
//! These SDK initializers would open Horizon service sessions. The host handles
//! their later requests directly, so startup only records which calls arrived.

#[cfg(target_os = "android")]
use std::ffi::c_void;

fn record(service: &str) {
    rt_config::log::log(format_args!("init takeover: {service} (no-op)"));
}

extern "C" fn diag_startup() {
    record("nndiagStartup");
}
extern "C" fn oe_initialize() {
    record("oe::Initialize");
}
extern "C" fn aoc_initialize() {
    record("aoc::Initialize");
}
extern "C" fn err_init_context() {
    record("err::InitializeContextWriterApi");
}
extern "C" fn fs_init_app() {
    record("fs::InitializeForApplication");
}
extern "C" fn pctl_initialize() {
    record("pctl::Initialize");
}
extern "C" fn diag_abort_observer() {
    record("diag::InitializeApplicationAbortObserver");
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_sdkinit_force: [super::ForceEntry; 7] = [
    super::ForceEntry {
        name: c"nndiagStartup".as_ptr(),
        function: diag_startup as *const c_void,
        why: c"connect to the lm log service; the host prints diagnostic logs itself".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn2oe10InitializeEv".as_ptr(),
        function: oe_initialize as *const c_void,
        why: c"connect to the am/oe environment services; environment queries are wired one by one to host defaults".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn3aoc10InitializeEv".as_ptr(),
        function: aoc_initialize as *const c_void,
        why: c"add-on content (DLC) service: no session opened (no service process); the owned list comes from the aoc interface in host_os/misc.rs (Reign of the Warlock, non-empty)".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn3err26InitializeContextWriterApiEv".as_ptr(),
        function: err_init_context as *const c_void,
        why: c"connect to the err error context service; the host does not report".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn2fs24InitializeForApplicationEv".as_ptr(),
        function: fs_init_app as *const c_void,
        why: c"connect to the fsp-srv file service; the file interface goes to the host file system + RomFS".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn4pctl10InitializeEv".as_ptr(),
        function: pctl_initialize as *const c_void,
        why: c"connect to the pctl parental controls service; single-player has no parental controls".as_ptr(),
    },
    super::ForceEntry {
        name: c"_ZN2nn4diag34InitializeApplicationAbortObserverEv".as_ptr(),
        function: diag_abort_observer as *const c_void,
        why: c"register with the system's abort observer; host crashes are printed by the signal handler".as_ptr(),
    },
];

#[test]
fn initializers_return() {
    diag_startup();
    oe_initialize();
    aoc_initialize();
    err_init_context();
    fs_init_app();
    pctl_initialize();
    diag_abort_observer();
}
