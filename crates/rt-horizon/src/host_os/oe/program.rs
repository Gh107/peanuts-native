// SPDX-License-Identifier: GPL-3.0-only
//! An application of several programs, one of which starts another (oe::ExecuteProgram). The host runs one program in a process, so another one, or
//! the same one again, needs a new process, which the launcher starts (nxlaunch.c). It is asked on a plain host thread after the sound and the
//! graphics are stopped; when it takes the switch, the process exits as `dm_host_shutdown` does, and the next program reads the parameter with
//! TryPopLaunchParameter; when it refuses, the game goes on.

use super::super::Text;
use super::super::cheats::dm_cheats_exit;
use super::super::game_log::diag_flush_repeats;
use super::super::native::{HostCondition, HostMutex, HostThread};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{OsStr, c_int, c_void};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::SeqCst};

unsafe extern "C" {
    /// `plat.h`: the callback on a host thread after `ns`.
    safe fn plat_after_ns(ns: u64, callback: extern "C" fn(*mut c_void), context: *mut c_void);
    /// `hle_hid.c`: `DM_REC`'s held state and buffered steps.
    safe fn dm_rec_finish();
    safe fn dm_audio_suspend(on: c_int);
    safe fn dm_gfx_suspend(on: c_int);
}

/// The most bytes of a launch parameter.
const PARAMETER: usize = 4096;

// ---------- What another program handed over ----------

/// The bytes of the file `DM_LAUNCH_PARAM` names, taken once, as on the console. Assassin's Creed: The Ezio Collection: the collection menu (program
/// 0) starts each game with "/launcher:off /gamesoundlanguage:en ...", and a game with none shows the menu.
pub unsafe extern "C" fn pop_parameter(size: *mut usize, out: *mut u8, room: usize) -> u32 {
    static POPPED: AtomicBool = AtomicBool::new(false);
    let give_size = |n| {
        if !size.is_null() {
            // SAFETY: the game's.
            unsafe { size.write(n) };
        }
    };
    give_size(0);
    let Some(path) = env_store::launch_parameter() else {
        return 0;
    };
    // the first try takes it, also one that fails: a game that asks each frame gets one red line
    if out.is_null() || room == 0 || POPPED.swap(true, SeqCst) {
        return 0;
    }
    let shown = Text(path.as_ptr());
    let Ok(file) = File::open(Path::new(OsStr::from_bytes(path.to_bytes()))) else {
        log(format_args!(
            "[RED] oe::TryPopLaunchParameter: cannot open DM_LAUNCH_PARAM {shown}: no parameter"
        ));
        return 0;
    };
    let most = room.min(PARAMETER);
    let mut bytes = Vec::new();
    let read = file.take(most as u64 + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.is_empty() || bytes.len() > most {
        log(format_args!(
            "[RED] oe::TryPopLaunchParameter: DM_LAUNCH_PARAM {shown} is empty, unreadable or longer than {most} bytes: no parameter"
        ));
        return 0;
    }
    // SAFETY: the game's buffer has `room`.
    unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
    give_size(bytes.len());
    log(format_args!(
        "oe::TryPopLaunchParameter: {} bytes from {shown}",
        bytes.len()
    ));
    1
}

/// Tears of the Kingdom (SDK 20.5.22) asks right after the window's setup; the SDK's own reads the applet proxy (null in
/// applet::GetPreviousProgramIndex).
pub extern "C" fn previous() -> c_int {
    env_store::previous_program().unwrap_or(-1)
}

// ---------- Starting another program ----------

/// Nonzero: the launcher took the switch.
type Launch =
    unsafe extern "C" fn(ctx: *mut c_void, index: c_int, param: *const c_void, n: usize) -> c_int;
static LAUNCH: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static LAUNCH_CTX: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// The launcher's. Called on a plain host thread after the host stopped audio and graphics: `index` is the program's (0 to 15), the parameter NULL
/// and 0 for none. Nonzero: it took the switch, and the process ends (`_exit(0)`); the next program reads the parameter from `DM_LAUNCH_PARAM`.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_exec_program_callback(launch: Option<Launch>, ctx: *mut c_void) {
    LAUNCH_CTX.store(ctx, SeqCst);
    LAUNCH.store(
        launch.map_or(null_mut(), |launch| launch as *mut c_void),
        SeqCst,
    );
}

fn launcher() -> Option<Launch> {
    let launch = LAUNCH.load(SeqCst);
    // SAFETY: one of `nxhost_exec_program_callback`.
    (!launch.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Launch>(launch) })
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    /// Nobody asks.
    No,
    /// The launcher is asked.
    Now,
    /// It took the switch: the process is ending.
    Taken,
}
static ASKED: HostMutex<Asked> = HostMutex::new(Asked::No);
static ANSWERED: HostCondition = HostCondition::new();

struct Request {
    launch: Launch,
    ctx: *mut c_void,
    index: c_int,
    parameter: Vec<u8>,
    taken: HostMutex<Option<bool>>,
    answered: HostCondition,
}
// SAFETY: the launcher's own pointer goes back to it, on whatever thread it is asked.
unsafe impl Send for Request {}
// SAFETY: as above.
unsafe impl Sync for Request {}

extern "C" fn too_late(_: *mut c_void) {
    log(format_args!(
        "[RED] oe::ExecuteProgram: the exit did not finish in 1.5 s, exiting at once"
    ));
    // SAFETY: ends the process.
    unsafe { libc::_exit(0) }
}

fn ask(request: &Request) {
    diag_flush_repeats(1);
    crate::hle_count::pn_hz_count_flush();
    dm_audio_suspend(1);
    dm_gfx_suspend(1);
    let bytes = &request.parameter;
    let parameter = if bytes.is_empty() {
        null()
    } else {
        bytes.as_ptr().cast()
    };
    // SAFETY: the launcher's, with what it gave and the parameter's bytes.
    let taken =
        unsafe { (request.launch)(request.ctx, request.index, parameter, bytes.len()) } != 0;
    if taken {
        plat_after_ns(1_500_000_000, too_late, null_mut());
    } else {
        log(format_args!(
            "[RED] oe::ExecuteProgram({}): the launcher refused the switch; the game carries on",
            request.index
        ));
        dm_gfx_suspend(0);
        dm_audio_suspend(0);
    }
    *request.taken.lock() = Some(taken);
    request.answered.signal();
    if !taken {
        return;
    }
    dm_rec_finish();
    dm_cheats_exit(); // a clean exit: no safe mode for the cheats at the next start
    // SAFETY: ends the process.
    unsafe { libc::_exit(0) }
}

extern "C" fn ask_on_its_thread(request: *mut c_void) -> *mut c_void {
    // SAFETY: the reference `execute` gave to this thread.
    let request = unsafe { Arc::from_raw(request.cast::<Request>().cast_const()) };
    ask(&request);
    null_mut()
}

fn wait_for_the_end() -> ! {
    loop {
        // SAFETY: no memory is involved.
        unsafe { libc::pause() };
    }
}

/// On the console it never returns. A save commit is atomic (`fs.rs`: a clone, then a rename), so the exit cannot leave half a save.
pub unsafe extern "C" fn execute(index: c_int, parameter: *const u8, n: usize) {
    let Some(launch) = launcher() else {
        log(format_args!(
            "[RED] oe::ExecuteProgram({index}, {n} bytes of parameters): the host runs only this program; the game carries on"
        ));
        return;
    };
    if !(0..=15).contains(&index) {
        log(format_args!(
            "[RED] oe::ExecuteProgram({index}, {n} bytes): not a program index; the game carries on"
        ));
        return;
    }
    let mut asked = ASKED.lock();
    if *asked != Asked::No {
        // a second caller while the launcher is asked waits for the answer
        while *asked == Asked::Now {
            ANSWERED.wait(&mut asked);
        }
        let taken = *asked == Asked::Taken;
        drop(asked);
        if taken {
            wait_for_the_end();
        }
        log(format_args!(
            "[RED] oe::ExecuteProgram({index}, {n} bytes): came while another call was asked, which the launcher refused; the game carries on"
        ));
        return;
    }
    *asked = Asked::Now;
    drop(asked);
    let bytes = if parameter.is_null() {
        Vec::new()
    } else {
        if n > PARAMETER {
            log(format_args!(
                "[RED] oe::ExecuteProgram({index}): parameter cut from {n} to {PARAMETER} bytes"
            ));
        }
        // SAFETY: the game's parameter of `n` bytes.
        unsafe { std::slice::from_raw_parts(parameter, n.min(PARAMETER)) }.to_vec()
    };
    log(format_args!(
        "oe::ExecuteProgram({index}, {} bytes): handing off to the launcher",
        bytes.len()
    ));
    let request = Arc::new(Request {
        launch,
        ctx: LAUNCH_CTX.load(SeqCst),
        index,
        parameter: bytes,
        taken: HostMutex::new(None),
        answered: HostCondition::new(),
    });
    let theirs = Arc::into_raw(request.clone()).cast_mut().cast();
    match HostThread::start(ask_on_its_thread, theirs, 0) {
        Some(thread) => thread.detach(),
        None => {
            ask_on_its_thread(theirs); // on this thread: it returns only when refused
        }
    }
    let mut answer = request.taken.lock();
    let taken = loop {
        match *answer {
            Some(taken) => break taken,
            None => request.answered.wait(&mut answer),
        }
    };
    drop(answer);
    *ASKED.lock() = if taken { Asked::Taken } else { Asked::No };
    ANSWERED.broadcast();
    if taken {
        wait_for_the_end();
    }
}

/// `hle_svc.c`, ExitProcess of program N above 0 (SONIC X SHADOW GENERATIONS: Sonic Generations' "Return to Game Select"): program `index` starts
/// again through the launcher, as [`execute`] with no parameter. It does not return when the launcher takes it; 0 when there is none or it refused.
#[unsafe(no_mangle)]
pub extern "C" fn dm_program_return(index: c_int) -> c_int {
    if launcher().is_none() {
        return 0;
    }
    let program = env_store::fs().program;
    log(format_args!(
        "ExitProcess of program {}: program {index} starts again through the launcher",
        Text(program.map_or(c"(profile)".as_ptr(), |p| p.as_ptr()))
    ));
    // SAFETY: no parameter.
    unsafe { execute(index, null(), 0) };
    0
}
