// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_time.c.
//! nn::time: a console reads the network-calibrated user clock through the time service, the host the phone's clock (one machine,
//! offline). The comparison of snapshots and the user clock's context are [`crate::clock`]'s.
//!
//! One clock is under the steady clock and the user clock, the host's real-time clock (GitHub issue #329). Horizon's steady clock counts
//! from the RTC: it runs on while the console sleeps and across restarts, and its source ID changes only when the RTC is reset. Here it was
//! the monotonic clock under one fixed source ID: on Android CLOCK_MONOTONIC stops in deep sleep and starts again at 0 at every boot. The
//! offset in the user clock's context (user time minus steady time) then grew by every hour the phone slept, and
//! CalculateStandardUserSystemClockDifferenceByUser reported that sleep as the user setting the clock forward; after a reboot the steady
//! clock went back. Tomodachi Life: Living the Dream shifts every timestamp of its save by such a change (main+0x8713a8 on 1.0.4), so the
//! hours the phone slept never counted, and warns at any change, even of a second: the context, read from two clocks one after the other,
//! could also come out a second off between two starts. Now the steady clock is that clock in seconds, and the user clock the same reading
//! plus a custom time's offset, which stays the same through sleep and restarts and changes only when a custom time is set or changed, which
//! games are meant to see. Changing the phone's own clock moves both, so a game counts it as time that passed.

use super::{Text, lock, on_big_stack, takeovers};
use crate::clock::{
    PnClockContext, PnClockSource, pn_clock_context, pn_clock_point_log, pn_clock_reading,
    pn_clock_span, pn_clock_user_change,
};
use libc::{time_t, tm};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::zeroed;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

const OK: u32 = 0;
const FAIL: u32 = 0x2a2;
const SECOND: i64 = 1_000_000_000;

unsafe extern "C" {
    /// `plat.h`: `clock_gettime` in nanoseconds.
    safe fn plat_clock_ns(clock: libc::clockid_t) -> u64;
    // guest_clock.rs, by the names a host test has for clocks of its own
    safe fn guest_ns() -> u64;
    safe fn guest_clock_read_wait();
    // the C library's
    #[link_name = "localtime"]
    fn phone_localtime(t: *const time_t) -> *mut tm;
    safe fn tzset();
    static tzname: [*const c_char; 2];
}

/// nn::time::CalendarTime.
#[repr(C)]
struct Calendar {
    year: i16,
    month: i8,
    day: i8,
    hour: i8,
    minute: i8,
    second: i8,
    reserved: i8,
}
const _: () = assert!(size_of::<Calendar>() == 8);

/// nn::time::CalendarAdditionalInfo; the offset is in seconds from UTC.
#[repr(C)]
struct CalendarInfo {
    week_day: u32,
    year_day: u32,
    zone: [u8; 8],
    summer: u32,
    offset: i32,
}
const _: () = assert!(size_of::<CalendarInfo>() == 24);

/// nn::time::SteadyClockTimePoint: 8 bytes of seconds and the 16 of the source ID.
type TimePoint = [u8; 24];
/// The host's steady clock. The number is its second: time points of the monotonic one (`-01`) belong to another clock, and a span to
/// them is unknown, as after an RTC reset.
const SOURCE: &[u8; 16] = b"dmhost-steady-02";

/// `DM_FIXED_TIME=<seconds>` (to compare two runs): the user clock always gives this value (and `main.c` pins the time zone to UTC). -1
/// without it.
fn fixed_time() -> i64 {
    static FIXED: OnceLock<i64> = OnceLock::new();
    *FIXED.get_or_init(|| {
        let fixed = env_store::fixed_time().unwrap_or(-1);
        if fixed >= 0 {
            log(format_args!(
                "DM_FIXED_TIME={fixed}: the user clock returns a fixed value"
            ));
        }
        fixed
    })
}

/// The real-time clock, read once at the first call of a run and advanced by the clock that counts sleep (follow-up of issue #329, asked
/// for in the review of PR #336). CLOCK_REALTIME itself steps when Android corrects the phone's clock (network or carrier time), backwards
/// too, and a span between two steady time points of one run then came out negative, which a Switch's steady clock never gives.
/// CLOCK_BOOTTIME only goes forward and counts deep sleep; it starts again at a reboot, which is a new run and a new anchor. So within a run
/// both clocks are monotonic and count sleep, and across runs they carry on through the real time each run starts from. A correction of the
/// phone's clock reaches the game at its next start, as time that passed.
fn host_ns() -> i64 {
    static ANCHOR: OnceLock<(i64, i64)> = OnceLock::new();
    let boot = || plat_clock_ns(libc::CLOCK_BOOTTIME) as i64;
    let (real, slept) =
        *ANCHOR.get_or_init(|| (plat_clock_ns(libc::CLOCK_REALTIME) as i64, boot()));
    real.wrapping_add(boot().wrapping_sub(slept))
}

/// How far the user clock is off the host's, in seconds: 0, or a custom time as Eden's "set the time" has it. `DM_TIME` starts the clock
/// there, and it advances as the host's does; `DM_TIME_OFFSET=<±seconds>` follows the host's at that distance. Both are a constant offset
/// from the first call on. `DM_FIXED_TIME` keeps precedence (a replay needs the same calendar time in every run).
fn user_offset() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        let now = host_ns();
        if let Some(offset) = env_store::time_offset() {
            log(format_args!(
                "DM_TIME_OFFSET={offset}: the user clock runs {offset:+} s off the host clock"
            ));
            return offset;
        }
        let Some(text) = env_store::start_time() else {
            return 0;
        };
        let Some(start) = local_seconds(text) else {
            log(format_args!(
                "[RED] DM_TIME={}: want YYYY-MM-DDTHH:MM[:SS]",
                Text(text.as_ptr())
            ));
            return 0;
        };
        log(format_args!(
            "DM_TIME={}: the user clock starts there and advances (epoch {start}, local time)",
            Text(text.as_ptr())
        ));
        start - now / SECOND
    })
}

/// `YYYY-MM-DDTHH:MM[:SS]` as wall-clock time in the host's zone, as Eden's "set the time" means it.
fn local_seconds(text: &CStr) -> Option<i64> {
    // SAFETY: zeros are a tm, and scanf has a place for each number.
    unsafe {
        let mut t: tm = zeroed();
        let numbers = libc::sscanf(
            text.as_ptr(),
            c"%d-%d-%dT%d:%d:%d".as_ptr(),
            &raw mut t.tm_year,
            &raw mut t.tm_mon,
            &raw mut t.tm_mday,
            &raw mut t.tm_hour,
            &raw mut t.tm_min,
            &raw mut t.tm_sec,
        );
        if numbers < 5 {
            return None;
        }
        t.tm_year = t.tm_year.wrapping_sub(1900);
        t.tm_mon = t.tm_mon.wrapping_sub(1);
        // timegm reads the fields as UTC; the zone's offset at that instant moves them back
        let start = libc::timegm(&mut t);
        Some(local(start).map_or(start, |l| start - l.tm_gmtoff))
    }
}

fn local(t: time_t) -> Option<tm> {
    // SAFETY: zeros are a tm to fill.
    unsafe {
        let mut to = zeroed();
        (!libc::localtime_r(&t, &mut to).is_null()).then_some(to)
    }
}

/// The user clock in seconds, the nanoseconds past them, and the steady clock's time point, all of one reading.
fn now() -> (i64, i64, TimePoint) {
    let offset = user_offset();
    let r = pn_clock_reading(host_ns(), offset, fixed_time());
    let mut point = [0; 24];
    point[..8].copy_from_slice(&r.steady.to_le_bytes());
    point[8..].copy_from_slice(SOURCE);
    (r.user, r.nanos, point)
}

extern "C" fn succeed() -> u32 {
    OK
}

extern "C" fn always() -> c_int {
    1
}

extern "C" fn never() -> c_int {
    0
}

/// The clocks that have no copy of the SDK's to set: SDK 5's Adjust calls the service through a pointer only the SDK's Initialize fills.
extern "C" fn adjust() {}

/// GetSpanBetween runs as it is in the SDK: it subtracts only when the source IDs match.
unsafe extern "C" fn steady_now(out: *mut TimePoint) -> u32 {
    // SAFETY: the game's time point.
    unsafe { *out = now().2 };
    OK
}

/// The user clock, and the adjustable one (Animal Crossing: New Horizons 3.0.3, whose days follow it): the SDK reads that from the time
/// service's shared memory, which the host never maps (an abort in MonotonicSystemClock::GetCurrentTime, sdk+0x4421cc on that build).
unsafe extern "C" fn user_time(out: *mut i64) -> u32 {
    // SAFETY: the game's PosixTime.
    unsafe { *out = now().0 };
    OK
}

/// The C library's real-time clock (SDK 17): clock_gettime(CLOCK_REALTIME) calls the source that nntimeStartup selects once
/// time::Initialize succeeds (sdk+0x8e414: 1 = the standard user clock, 2 = the adjustable one; 0, the system tick, before that), and
/// std::chrono::system_clock::now() throws on its failure. The SDK's getters ask the time service: Ace Attorney Investigations Collection
/// called std::terminate at its first real-time read, right after the first-boot language dialog (main+0x3f3f68; found by armyja, GitHub
/// issue #18).
unsafe extern "C" fn real_timespec(out: *mut [i64; 2]) -> c_int {
    let (seconds, nanos, _) = now();
    // SAFETY: the game's timespec.
    unsafe { *out = [seconds, nanos] };
    0
}

/// The C library's monotonic clock (SDK 22): musl's clock_gettime dispatches CLOCK_MONOTONIC to the steady clock through an ifunc over
/// this symbol, whose SDK implementation asks the time service's shared memory, which the host never maps. Unbound, the call fails and
/// std::chrono::steady_clock::now() throws std::system_error: Well Dweller reached that at its first frame timer read (sdk+0x5f2e58 →
/// std::terminate). The host's monotonic clock answers, not the steady time points' clock, which moves when the phone's is set; frame timers
/// measure with this one (issue #329). It stands while the game is paused, as the system ticks do: a timer never sees the pause.
unsafe extern "C" fn monotonic_timespec(out: *mut [i64; 2]) -> c_int {
    guest_clock_read_wait();
    let t = guest_ns();
    // SAFETY: the game's timespec.
    unsafe { *out = [(t / SECOND as u64) as i64, (t % SECOND as u64) as i64] };
    0
}

/// The user clock's context (0x20 bytes: an offset and the steady time point it was made at; user time = offset + a steady time point of
/// the same source ID). The SDK reads it from the time service's shared memory, which the host never opens: it returns 0x74 and writes
/// nothing. Unity's DateTime.UtcNow (Engage main+0x4ad40c; Ace Attorney Investigations 1&2 per PR #14) then never starts its clock and
/// reads 0001-01-01. Unity takes its time from GetCurrentTime plus system ticks and only compares the context to notice the clock being
/// set, so like a Switch's it stays the same until the host clock moves against the guest ticks by more than a second: a sleep, which they do
/// not count. With `DM_FIXED_TIME` it is made once.
unsafe extern "C" fn user_context(out: *mut [u8; 32]) -> u32 {
    static CONTEXT: Mutex<Option<PnClockContext>> = Mutex::new(None);
    // The clock is read under the lock, so that a context of an older reading never replaces a newer one, and once, so that the offset is
    // the custom time's own (issue #329).
    let mut context = lock(&CONTEXT);
    let context = context.get_or_insert_default();
    let (user, _, point) = now();
    let delta = pn_clock_context(context, user, &point, guest_ns(), fixed_time() >= 0);
    if delta != 0 {
        log(format_args!(
            "time: host clock moved {delta:+} s against the guest ticks, new user clock context"
        ));
    }
    // SAFETY: the game's SystemClockContext.
    unsafe { *out = context.bytes };
    OK
}

extern "C" fn user_now() -> i64 {
    now().0
}

/// Pairs with [`user_now`], so it is taken over with it.
unsafe extern "C" fn to_time_t(t: *const i64) -> i64 {
    // SAFETY: the game's time_point.
    unsafe { *t }
}

/// The C string `from` cut to `to`, with a 0 after it. What was behind that stays.
///
/// # Safety
/// `from` is a C string.
unsafe fn put(to: &mut [u8], from: *const c_char) {
    // SAFETY: the caller's contract.
    let from = unsafe { CStr::from_ptr(from) }.to_bytes();
    let n = from.len().min(to.len() - 1);
    to[..n].copy_from_slice(&from[..n]);
    to[n] = 0;
}

/// The host's zone in place of the time service's rules. The form with a rule of the game's (Monster Hunter Rise, SDK 11) has it as a
/// fourth argument: the rule came from [`load_rule`] and stays unused.
unsafe extern "C" fn to_calendar(
    calendar: *mut Calendar,
    info: *mut CalendarInfo,
    time: *const i64,
) -> u32 {
    static TOLD: AtomicBool = AtomicBool::new(false);
    // SAFETY: the game's PosixTime.
    let time = unsafe { *time };
    let Some(t) = local(time) else {
        return FAIL; // a year no calendar holds
    };
    let zone = |none: &'static CStr| {
        if t.tm_zone.is_null() {
            none.as_ptr()
        } else {
            t.tm_zone.cast()
        }
    };
    let year = t.tm_year.wrapping_add(1900);
    if !TOLD.swap(true, Relaxed) {
        log(format_args!(
            "ToCalendarTime: first conversion {time} → {year:04}-{:02}-{:02} {:02}:{:02} (time zone {}, offset {} s)",
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            Text(zone(c"?")),
            t.tm_gmtoff
        ));
    }
    // SAFETY: what the game asks for; the zone is the C library's.
    unsafe {
        if !calendar.is_null() {
            *calendar = Calendar {
                year: year as i16,
                month: (t.tm_mon + 1) as i8,
                day: t.tm_mday as i8,
                hour: t.tm_hour as i8,
                minute: t.tm_min as i8,
                second: t.tm_sec as i8,
                reserved: 0,
            };
        }
        if !info.is_null() {
            let mut name = [0; 8];
            put(&mut name, zone(c"UTC"));
            *info = CalendarInfo {
                week_day: t.tm_wday as u32,
                year_day: t.tm_yday as u32,
                zone: name,
                summer: u32::from(t.tm_isdst > 0),
                offset: t.tm_gmtoff as i32,
            };
        }
    }
    OK
}

extern "C" fn load_rule(_rule: *mut c_void, name: *const c_char) -> u32 {
    let name = if name.is_null() { c"?".as_ptr() } else { name };
    // SAFETY: a LocationName, which has 36 bytes.
    let name = unsafe { super::cut(name, 36) };
    log(format_args!(
        "time::LoadTimeZoneRule {} (host time zone used instead)",
        String::from_utf8_lossy(&name)
    ));
    OK
}

/// A clock snapshot (Tears of the Kingdom: CreateWithStandardSystemClock asks the time service, which the host never opens → abort in
/// sm::Initialize). 0xD0 bytes, laid out as Ryujinx lays out the service's ClockSnapshot and as this SDK's constructor clears it (its last
/// store is the byte at +0xcd): +0x00 user clock context, +0x20 network clock context, +0x40 user time, +0x48 network time, +0x50 / +0x58
/// user / network calendar, +0x60 / +0x78 their additional info, +0x90 steady time point, +0xa8 location name (0x24), +0xcc automatic
/// correction, +0xcd type. Offline, the network fields stay 0, so CalculateSpanBetween uses the steady time points.
///
/// The SDK passes type 1 for standard snapshots and 2 for adjustable ones; 0 is uninitialized. The adjustable user clock reads host time
/// already, and its SDK entry otherwise dereferences the time service's session.
unsafe extern "C" fn snapshot<const TYPE: u8>(out: *mut [u8; 0xd0]) -> u32 {
    // SAFETY: the game's ClockSnapshot, 8-byte aligned.
    unsafe {
        *out = [0; 0xd0];
        let at = out.cast::<u8>();
        let (user, _, point) = now(); // user time and steady time point of one reading (issue #329)
        // The context is the same in every snapshot until the host clock is set. Worked out per snapshot, it moved by a second at random, a
        // "clock change" to the user difference below
        user_context(at.cast());
        *at.add(0x40).cast() = user;
        to_calendar(at.add(0x50).cast(), at.add(0x60).cast(), &user);
        *at.add(0x90).cast() = point;
        tzset();
        let zone = tzname[0];
        let named = !zone.is_null() && *zone != 0;
        let zone = if named { zone } else { c"UTC".as_ptr() };
        put(&mut *at.add(0xa8).cast::<[u8; 0x24]>(), zone);
        *at.add(0xcd) = TYPE;
    }
    OK
}

/// A line for the first few snapshot comparisons a game cannot take at face value (issue #329): two steady clocks, or a user clock
/// change. A save from another console or emulator, or from a host before the fix, has another source ID; the game decides what a change
/// means (Tomodachi Life warns and holds its shops). `at`: which time points are told.
///
/// # Safety
/// `a` and `b` are snapshots.
unsafe fn note(what: &str, a: *const u8, b: *const u8, at: usize) {
    static LINES: AtomicU32 = AtomicU32::new(0);
    if LINES.fetch_add(1, Relaxed) >= 8 {
        return;
    }
    // SAFETY: the caller's contract; a time point has any alignment.
    let points: [&TimePoint; 2] = unsafe { [&*a.add(at).cast(), &*b.add(at).cast()] };
    let [a, b] = points.map(|p| pn_clock_point_log(p));
    log(format_args!(
        "time: {what} (steady time points {} of source {}, {} of source {})",
        a.seconds,
        Text(a.source.as_ptr()),
        b.seconds,
        Text(b.source.as_ptr())
    ));
}

/// Arithmetic on two snapshots: the SDK hands both to the time service (a call through its session, AbortImpl when there is none:
/// STEINS;GATE RE:BOOT's and Tears of the Kingdom's SDK); the host computes what the service does (as Ryujinx's time service). TimeSpan is
/// nanoseconds. It returns a bool, not a Result: true when the span was stored (SDK 12 to 20 end it with `cset w0, eq` on the service's
/// result, Metroid Dread's sdk+0x3ab540, Tears of the Kingdom's sdk+0x440f60); a Result 0 read as false (Super Smash Bros. Ultimate's Spirit
/// Board refilled at every visit, found by MacNativeGames).
unsafe extern "C" fn span_between(out: *mut i64, a: *const u8, b: *const u8) -> c_int {
    // SAFETY: the game's snapshots and TimeSpan.
    unsafe {
        let source = pn_clock_span(a, b, out);
        let what = match source {
            PnClockSource::Network => {
                "CalculateSpanBetween: two steady clocks, the span comes from the network times"
            }
            PnClockSource::Unknown => {
                "CalculateSpanBetween: two steady clocks and no network time, the span is unknown"
            }
            PnClockSource::Steady => return 1,
        };
        note(what, a, b, 0x90);
        c_int::from(source != PnClockSource::Unknown)
    }
}

/// How far the user moved the user clock between two snapshots (asked at Pokémon: Let's Go's first save, PR #36): the change of the
/// contexts' offset, 0 when their steady sources differ or both snapshots have automatic correction on. Setting or changing a custom time
/// shows up here; sleep or a restart does not (issue #329).
unsafe extern "C" fn user_change(a: *const u8, b: *const u8) -> i64 {
    // SAFETY: the game's snapshots.
    unsafe {
        let change = pn_clock_user_change(a, b);
        if change.seconds != 0 {
            let moved = change.seconds;
            let what = format!("the user clock was moved {moved:+} s between two snapshots");
            note(&what, a, b, 0x08);
        }
        change.nanoseconds
    }
}

/// # Safety
/// `c` is a CalendarTime.
unsafe fn fields(c: *const Calendar) -> tm {
    // SAFETY: the caller's contract; zeros are a tm.
    unsafe {
        let (c, mut t) = (&*c, zeroed::<tm>());
        t.tm_year = c_int::from(c.year) - 1900;
        t.tm_mon = c_int::from(c.month) - 1;
        t.tm_mday = c.day.into();
        t.tm_hour = c.hour.into();
        t.tm_min = c.minute.into();
        t.tm_sec = c.second.into();
        t
    }
}

/// The reverse: local calendar → absolute seconds (13 Sentinels). Around a daylight-saving switch one local time maps to 0 or 2 absolute
/// seconds; the host's mktime gives one. The form with a rule (Pokémon Legends: Z-A, SDK 19) has it as a fifth argument.
unsafe extern "C" fn to_posix(
    count: *mut c_int,
    out: *mut i64,
    n: c_int,
    calendar: *const Calendar,
) -> u32 {
    // SAFETY: what the game asks for.
    unsafe {
        let mut t = fields(calendar);
        t.tm_isdst = -1;
        let time = libc::mktime(&mut t);
        if !count.is_null() {
            *count = c_int::from(n > 0);
        }
        if n > 0 && !out.is_null() {
            *out = time;
        }
    }
    OK
}

/// UTC calendar → absolute seconds (Super Mario Odyssey).
unsafe extern "C" fn to_posix_utc(calendar: *const Calendar) -> i64 {
    // SAFETY: the game's CalendarTime.
    unsafe { libc::timegm(&mut fields(calendar)) }
}

// The C library's local time goes to the phone's: the SDK's own localtime, localtime_r and mktime have no time zone data and always use
// UTC (a game's local timestamps were off by the zone's offset). A Switch converts by the system time zone, so only following the
// phone's is consistent; it is pinned to UTC for a comparison with DM_FIXED_TIME (main.c). struct tm has the same layout on both sides.
// gmtime, gmtime_r and timegm are UTC anyway and are not taken over. libc_table.rs's entries of these names take effect only without a
// definition, and the SDK has one.
unsafe extern "C" fn local_time(t: *const time_t) -> *mut tm {
    // SAFETY: the game's time_t.
    unsafe { phone_localtime(t) }
}
unsafe extern "C" fn local_time_r(t: *const time_t, out: *mut tm) -> *mut tm {
    // SAFETY: the game's time_t and tm.
    unsafe { libc::localtime_r(t, out) }
}
unsafe extern "C" fn make_time(t: *mut tm) -> time_t {
    // SAFETY: the game's tm.
    unsafe { libc::mktime(t) }
}

/// The periodic benefit claim (a game's daily reward check against the user clock). The SDK's own asks the time service's session, so
/// NN_SDK_REQUIRES(g_pStaticService) aborted with "Result 0": Xenoblade Chronicles X: Definitive Edition 1.0.2 stopped a minute into play
/// once its save turns the check on (issue #162; caller main+0x13ca180). The claim context lives in the game's save in the SDK's private
/// layout, so it is not touched: the answer is 1, nothing to claim now (the caller acts on 0 only and asks again later). That reward does not
/// trigger; the game plays on.
extern "C" fn claim_benefit() -> c_int {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.swap(true, Relaxed) {
        log(format_args!(
            "time: ClaimPeriodicBenefitWithUserSystemClock: nothing claimable on the host (no time service session); the game's periodic reward does not trigger"
        ));
    }
    1
}

on_big_stack! {
    claim_benefit_big "pn_time_claim_benefit_bs" claim_benefit;
}

takeovers! { pn_hle_time_force:
    c"_ZN2nn4time10InitializeEv" => succeed, c"connect to the time service; clocks come from the host system time instead";
    c"_ZN2nn4time13IsInitializedEv" => always, c"the time service is taken over, always initialized";
    c"_ZN2nn4time19StandardSteadyClock19GetCurrentTimePointEPNS0_20SteadyClockTimePointE" => steady_now, c"steady clock → host real-time clock (seconds), fixed source ID";
    c"_ZN2nn4time38GetStandardSteadyClockCurrentTimePointEPNS0_20SteadyClockTimePointE" => steady_now, c"steady clock (the free function form, SDK 20) → host real-time clock";
    c"_ZN2nn4time23StandardUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE" => user_time, c"user clock → host time()";
    c"_ZN2nn4time25AdjustableUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE" => user_time, c"adjustable user clock → host time(), as the user clock";
    c"_ZN2nn4time25AdjustableUserSystemClock6AdjustEv" => adjust, c"adjustable user clock: the host's clock, nothing to adjust";
    c"_ZN2nn4time28AdjustableNetworkSystemClock6AdjustEv" => adjust, c"adjustable network clock: no copy of the SDK's to adjust";
    c"_ZN2nn4time41GetStandardUserSystemClockCurrentTimespecEP8timespec" => real_timespec, c"C library real-time clock from the user clock → host real time";
    c"_ZN2nn4time43GetAdjustableUserSystemClockCurrentTimespecEP8timespec" => real_timespec, c"C library real-time clock from the adjustable user clock → host real time";
    c"_ZN2nn4time37GetStandardSteadyClockCurrentTimespecEP8timespec" => monotonic_timespec, c"C library monotonic clock from the steady clock → host monotonic time";
    c"_ZN2nn4time23StandardUserSystemClock21GetSystemClockContextEPNS0_18SystemClockContextE" => user_context, c"user clock context from the time service; the host's user clock over its steady clock, renewed when the host clock is set";
    c"_ZN2nn4time23StandardUserSystemClock3nowEv" => user_now, c"user clock → host time()";
    c"_ZN2nn4time23StandardUserSystemClock9to_time_tERKNSt3__16chrono10time_pointINS0_17SystemClockTraitsENS3_8durationIlNS2_5ratioILl1ELl1EEEEEEE" => to_time_t, c"the SDK implementation pairs with now(), taken over with it";
    c"_ZN2nn4time14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeE" => to_calendar, c"time zone rules of the time service; uses the host localtime_r instead";
    c"_ZN2nn4time16LoadTimeZoneRuleEPNS0_12TimeZoneRuleERKNS0_12LocationNameE" => load_rule, c"time zone rule from the time service; the host converts with its own zone, the rule stays unused";
    c"_ZN2nn4time14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeERKNS0_12TimeZoneRuleE" => to_calendar, c"conversion with an explicit time zone rule; same as the device zone (host localtime_r)";
    c"_ZN2nn4time26StandardNetworkSystemClock20IsAccuracySufficientEv" => never, c"network clock accuracy (time service): offline, never sufficient";
    c"_ZN2nn4time13ClockSnapshot29CreateWithStandardSystemClockEPS1_" => snapshot::<1>, c"snapshot from the time service; the host fills it on the spot (offline: network clock 0)";
    c"_ZN2nn4time13ClockSnapshot31CreateWithAdjustableSystemClockEPS1_" => snapshot::<2>, c"adjustable clock snapshot from host time; the host has no time service session";
    c"_ZN2nn4time20CalculateSpanBetweenEPNS_8TimeSpanERKNS0_13ClockSnapshotES5_" => span_between, c"span between two snapshots (time service): their steady time points, else their network times";
    c"_ZN2nn4time48CalculateStandardUserSystemClockDifferenceByUserERKNS0_13ClockSnapshotES3_" => user_change, c"user clock change between two snapshots (time service): from their user clock offsets";
    c"_ZN2nn4time11ToPosixTimeEPiPNS0_9PosixTimeEiRKNS0_12CalendarTimeE" => to_posix, c"time zone rules of the time service; uses the host mktime instead";
    c"_ZN2nn4time11ToPosixTimeEPiPNS0_9PosixTimeEiRKNS0_12CalendarTimeERKNS0_12TimeZoneRuleE" => to_posix, c"conversion with an explicit time zone rule; same as the device zone (host mktime)";
    c"_ZN2nn4time18ToPosixTimeFromUtcERKNS0_12CalendarTimeE" => to_posix_utc, c"UTC calendar → absolute seconds; host timegm";
    c"localtime" => local_time, c"local time → host localtime (follows the system time zone)";
    c"localtime_r" => local_time_r, c"local time → host localtime_r (follows the system time zone)";
    c"mktime" => make_time, c"local calendar → absolute seconds, host mktime (follows the system time zone)";
    c"_ZN2nn4time39ClaimPeriodicBenefitWithUserSystemClockEPNS0_27PeriodicBenefitClaimContextERKNS0_13ClockSnapshotERKNS_8TimeSpanES8_PKNS0_25CheckCalendarTimeCallbackE" => claim_benefit_big, c"periodic benefit claim; no time service session on the host, so nothing is claimable (the SDK's version aborts without one)";
}
