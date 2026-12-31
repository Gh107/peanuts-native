// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_sdk16.c.
//! What small system calls answer that newer SDKs (16) send to services: of `nn::oe`, of `nn::time`, the shop's page and the codes of the
//! console's languages. The host gives the values itself or says that there is none.

use super::module::modules;
use super::offline::{OK, nothing, succeed, unavailable};
use super::profile::profile;
use super::{Applet, on_big_stack, takeovers};
use crate::language::{PN_LANGUAGES, pn_hz_language_code, pn_hz_language_is};
use rt_config::log::log;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::zeroed;

unsafe extern "C" {
    safe fn now_ns() -> u64;
    /// `main.c`: when the process started, on that clock.
    static g_t0_ns: u64;
    /// `hle_thread.c`.
    fn hle_signal_system_event(event: *mut c_void);
}

/// As `strlcpy`: `N` bytes with a 0 at the end, and zeros after it.
///
/// # Safety
/// `out` has room for `N`.
unsafe fn give_text<const N: usize>(out: *mut c_char, text: &CStr) {
    let mut to = [0u8; N];
    for (to, from) in to[..N - 1].iter_mut().zip(text.to_bytes()) {
        *to = *from;
    }
    // SAFETY: the caller's contract.
    unsafe { out.cast::<[u8; N]>().write_unaligned(to) };
}

// ---------- oe ----------

/// The version of the control data (NACP), by main's build ID (the profile's build rows); `None` for an unknown build.
fn main_version() -> Option<&'static CStr> {
    let known = |build| profile().display_version(build);
    let mains = modules().iter().filter(|m| m.name() == c"main");
    mains.filter_map(|m| known(m.build_id())).last()
}

/// The same for the online account's token (`rt-multiplayer` `online/host.rs`), null for an unknown build.
#[unsafe(no_mangle)]
pub extern "C" fn dm_main_display_version() -> *const c_char {
    main_version().map_or(std::ptr::null(), CStr::as_ptr)
}

/// DisplayVersion, 16 characters. An unknown build is 1.0.0.
unsafe extern "C" fn display_version(out: *mut c_char) {
    // SAFETY: the game's DisplayVersion.
    unsafe { give_text::<16>(out, main_version().unwrap_or(c"1.0.0")) };
}

unsafe extern "C" fn volume_balance(system: *mut f32, application: *mut f32) {
    // SAFETY: the game's.
    unsafe {
        system.write(1.0);
        application.write(1.0);
    }
}

/// nn::TimeSpan, in nanoseconds: the time since the host started.
extern "C" fn active_time() -> i64 {
    // SAFETY: written before the game runs.
    now_ns().wrapping_sub(unsafe { g_t0_ns }) as i64
}

// ---------- time ----------

/// CalendarTime = { int16 year; int8 month, day, hour, minute, second }, by value.
unsafe extern "C" fn utc_calendar(time: *const i64) -> u64 {
    // SAFETY: the game's PosixTime, and zeros are a tm to fill.
    let t = unsafe {
        let seconds = *time as libc::time_t;
        let mut t: libc::tm = zeroed();
        libc::gmtime_r(&seconds, &mut t);
        t
    };
    let byte = |value: c_int, at: u32| u64::from(value as u8) << at;
    u64::from(t.tm_year.wrapping_add(1900) as u16)
        | byte(t.tm_mon + 1, 16)
        | byte(t.tm_mday, 24)
        | byte(t.tm_hour, 32)
        | byte(t.tm_min, 40)
        | byte(t.tm_sec, 48)
}

/// LocationName, 0x24 characters: the name of the host's time zone.
unsafe extern "C" fn location_name(out: *mut c_char) -> u32 {
    unsafe extern "C" {
        safe fn tzset();
        static tzname: [*const c_char; 2];
    }
    // SAFETY: the C library's, a name that stays until the next tzset; then the game's LocationName.
    unsafe {
        tzset();
        let zone = tzname[0];
        let zone = if zone.is_null() || *zone == 0 {
            c"UTC"
        } else {
            CStr::from_ptr(zone)
        };
        give_text::<0x24>(out, zone);
    }
    OK
}

/// The event of `AsyncEnsureNetworkClockAvailabilityTask`: no request is sent, it fires at once and the result is failure. The game's object
/// stays as it is.
#[repr(C, align(16))]
struct Event(UnsafeCell<[u8; 0x100]>);
// SAFETY: only the game and the kernel's event table look into it.
unsafe impl Sync for Event {}
static NETWORK_CLOCK: Event = Event(UnsafeCell::new([0; 0x100]));

extern "C" fn network_clock_event() -> *mut c_void {
    let event = NETWORK_CLOCK.0.get().cast();
    // SAFETY: an event's room.
    unsafe { hle_signal_system_event(event) };
    event
}
extern "C" fn start_network_clock() -> u32 {
    network_clock_event();
    OK
}

// ---------- ec: the shop, with the page that upgrades a game to its Switch 2 edition ----------
// It is not opened. The game does not look at the answer.

extern "C" fn shop_upgrade(edition: c_int) {
    let _applet = Applet::enter(c"shop");
    log(format_args!(
        "ec::ShowShopApplicationInformationForUpgrade({edition}) (cut)"
    ));
}
extern "C" fn shop_upgrade_of_user(edition: c_int, _user: *const c_void) {
    let _applet = Applet::enter(c"shop");
    log(format_args!(
        "ec::ShowShopApplicationInformationForUpgrade({edition}, user) (cut)"
    ));
}

// What logs needs more than a game thread's stack: a small one overflowed in the Mii editor's stand-in.
on_big_stack! {
    shop_upgrade_big "pn_system_shop_upgrade_bs" shop_upgrade;
    shop_upgrade_of_user_big "pn_system_shop_upgrade_of_user_bs" shop_upgrade_of_user;
}

// ---------- settings: languages and their codes ----------
// On the console MakeLanguageCode asks the settings service, and Super Mario 3D World + Bowser's Fury (SDK 10) connected to it at its first
// comparison. The table is public and fixed ([`crate::language`]).

unsafe extern "C" fn is_language(language: *const i32, code: *const c_char) -> u32 {
    // SAFETY: the game's enum and code.
    unsafe { pn_hz_language_is(*language, code) }.into()
}
unsafe extern "C" fn is_code(code: *const c_char, language: *const i32) -> u32 {
    // SAFETY: as above.
    unsafe { is_language(language, code) }
}
extern "C" fn language_code(language: i32) -> u64 {
    pn_hz_language_code(language)
}

/// Every code the system offers, in nn::settings::Language order, as the settings service lists them. Paper Mario: The Thousand-Year Door
/// (SDK 15) asks for 32 in nnMain and takes the place of GetDesiredLanguage's code in the list as its language (main+0x327888); the SDK's own
/// version aborted in sm::Initialize.
unsafe extern "C" fn language_codes(out: *mut u64, room: c_int) -> c_int {
    let n = room.clamp(0, PN_LANGUAGES as c_int);
    for i in 0..n {
        // SAFETY: the game's list has room for `room`.
        unsafe { out.add(i as usize).write_unaligned(pn_hz_language_code(i)) };
    }
    n
}

/// Catherine: Full Body (SDK 8.2.1) compares LanguageCode::Make(0 to this) with GetDesiredLanguage's code (main+0x117590).
extern "C" fn language_count() -> c_int {
    PN_LANGUAGES as c_int
}

takeovers! { pn_hle_system_force:
    c"_ZN2nn2oe15SetCpuBoostModeENS0_12CpuBoostModeE" => nothing, c"CPU boost mode; the host does not scale clocks";
    c"_ZN2nn2oe17GetDisplayVersionEPNS0_14DisplayVersionE" => display_version, c"display version (by the main build ID)";
    c"_ZN2nn2oe24GetExpectedVolumeBalanceEPfS1_" => volume_balance, c"system / application volume balance; the host always reports 1:1";
    c"_ZN2nn2oe24SetExpectedVolumeBalanceEff" => nothing, c"volume balance; the host ignores it";
    c"_ZN2nn2oe25GetProgramTotalActiveTimeEv" => active_time, c"total active time → time since the host started";
    c"_ZN2nn2oe31EnterExitRequestHandlingSectionEv" => nothing, c"exit request critical section; the host exits through SIGTERM / the lifecycle";
    c"_ZN2nn2oe31LeaveExitRequestHandlingSectionEv" => nothing, c"exit request critical section; the host ignores it";
    c"_ZN2nn4time19ToCalendarTimeInUtcERKNS0_9PosixTimeE" => utc_calendar, c"absolute seconds → UTC calendar (host gmtime_r)";
    c"_ZN2nn4time21GetDeviceLocationNameEPNS0_12LocationNameE" => location_name, c"device time zone name → host time zone";
    c"_ZN2nn4time26StandardNetworkSystemClock14GetCurrentTimeEPNS0_9PosixTimeE" => unavailable, c"network clock (offline, unavailable)";
    c"_ZN2nn4time8FinalizeEv" => succeed, c"pairs with Initialize; the host has no session";
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTaskC1Ev" => nothing, c"network clock task constructor; the host opens no session";
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTaskD1Ev" => nothing, c"network clock task destructor; no session to close";
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask10InitializeENS_2os14EventClearModeE" => succeed, c"network clock task init (offline)";
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask9StartTaskEv" => start_network_clock, c"network clock task start: finishes at once with failure";
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask14GetFinishEventEv" => network_clock_event, c"network clock task finish event: already signalled";
    c"_ZN2nn4time39AsyncEnsureNetworkClockAvailabilityTask9GetResultEv" => unavailable, c"network clock task result: offline, failure";
    c"_ZN2nn2ec40ShowShopApplicationInformationForUpgradeENS0_14UpgradeEditionE" => shop_upgrade_big, c"shop upgrade page, out of scope; no-op";
    c"_ZN2nn2ec40ShowShopApplicationInformationForUpgradeENS0_14UpgradeEditionERKNS_7account10UserHandleE" => shop_upgrade_of_user_big, c"shop upgrade page (given user), out of scope; no-op";
    c"_ZN2nn8settingseqERKNS0_8LanguageERKNS0_12LanguageCodeE" => is_language, c"language enum vs. language code comparison (returns bool)";
    c"_ZN2nn8settingseqERKNS0_12LanguageCodeERKNS0_8LanguageE" => is_code, c"language code vs. language enum comparison (returns bool)";
    c"_ZN2nn8settings12LanguageCode4MakeENS0_8LanguageE" => language_code, c"language enum → language code (8 bytes returned by value)";
    c"_ZN2nn8settings25GetAvailableLanguageCodesEPNS0_12LanguageCodeEi" => language_codes, c"available language codes (the fixed system table)";
    c"_ZN2nn8settings29GetAvailableLanguageCodeCountEv" => language_count, c"number of available language codes (the fixed system table)";
}
