// SPDX-License-Identifier: GPL-3.0-only
//! What no host has: a mouse, a keyboard, the Switch 2's mouse sensors, the console's own six-axis sensor, the debug pad and the Poké Ball Plus. The SDK's own
//! calls read the hid service, which is not there; these answer as with nothing connected.

use super::super::offline::{none_1st, nothing, succeed};
use super::super::takeovers;
use super::pad::next_sample;
use crate::console_six_axis::pn_hz_console_six_axis_handle;
use std::ffi::c_int;

extern "C" fn zero() -> u32 {
    0
}
extern "C" fn one() -> u32 {
    1
}
/// Asked and answered: there is none.
unsafe extern "C" fn none<T: Default>(out: *mut T) -> u32 {
    // SAFETY: the game's.
    unsafe { out.write(T::default()) };
    1
}

/// A state of `WORDS` doublewords: a sampling number, then nothing, not connected. 13 Sentinels asks for the mouse's every frame.
unsafe extern "C" fn sampled<const WORDS: usize>(out: *mut [i64; WORDS]) {
    let mut state = [0; WORDS];
    state[0] = next_sample();
    // SAFETY: the game's.
    unsafe { out.write(state) };
}
/// The history form (Monster Hunter Rise the keyboard's; Hollow Knight: Silksong, Unity 6, main+0x1296c60, the debug pad's every frame): every entry asked
/// for, newest first, with sampling numbers that count down.
unsafe extern "C" fn all_sampled<const WORDS: usize>(out: *mut [i64; WORDS], n: c_int) -> c_int {
    let newest = next_sample();
    for i in 0..n.max(0) {
        let mut state = [0; WORDS];
        state[0] = newest - i64::from(i);
        // SAFETY: the game's room for `n`.
        unsafe { out.add(i as usize).write(state) };
    }
    n.max(0)
}
/// Its sampling number, attributes, buttons and two sticks (Super Mario Odyssey polls it).
unsafe extern "C" fn debug_pad(out: *mut [u64; 4]) {
    // SAFETY: the game's.
    unsafe { out.write([0; 4]) };
}

/// The npad's id and the sensor's type, as sdk hid::utility::MakeJcmsHandle makes it.
unsafe extern "C" fn sensor_handle(id: *const u32, kind: *const u32) -> u32 {
    // SAFETY: the game's.
    unsafe { *id & 0xff | (*kind & 0xff) << 8 }
}

/// ResultPalmaInvalidHandle (202-3302), as for a handle that is not connected.
const NO_PALMA: u32 = 202 | 3302 << 9;
extern "C" fn no_palma() -> u32 {
    NO_PALMA
}

takeovers! { pn_hle_hid_absent_force:
    c"_ZN2nn3hid15InitializeMouseEv" => nothing, c"mouse; not provided by the host";
    c"_ZN2nn3hid14GetMouseStatesEPNS0_10MouseStateEi" => zero, c"mouse states: 0 entries";
    c"_ZN2nn3hid13GetMouseStateEPNS0_10MouseStateE" => sampled::<5>, c"mouse state: not connected (MouseState 0x28 bytes zeroed)";
    c"_ZN2nn3hid18InitializeKeyboardEv" => nothing, c"keyboard; not provided by the host";
    c"_ZN2nn3hid16GetKeyboardStateEPNS0_13KeyboardStateE" => sampled::<6>, c"keyboard state: not connected (KeyboardState 0x30 bytes zeroed)";
    c"_ZN2nn3hid17GetKeyboardStatesEPNS0_13KeyboardStateEi" => all_sampled::<6>, c"keyboard state history: not connected (each 0x30-byte entry zeroed)";
    // The key codes of the system's keyboard layout, which the SDK asks the settings service for. DRAGON QUEST VII Reimagined (Unreal Engine 4.27, main+0x1f0eb4) reads
    // the keyboard's state, then zeroes a 0x1000-byte map and fetches it before it translates keys with kpr::GetKeyCode
    c"_ZN2nn3kpr13GetKeyCodeMapEPNS0_10KeyCodeMapE" => nothing, c"keyboard layout key code map: none (no keyboard; the caller's map is left as it is)";
    // The merged mouse pointer (Switch 2; Pokemon Pokopia, main+0x11251dc, skips its mouse code on these answers, main+0x112638c, +0x11262b4). The merged handle exists
    // without a device on the console too
    c"_ZN2nn3hid14FinalizeNmouseEv" => nothing, c"merged mouse: nothing to release";
    c"_ZN2nn3hid26SetMergedNmouseSourceTypesENS_4util10BitFlagSetILi32ENS0_10NmouseTypeEEE" => nothing, c"merged mouse sources: no device";
    c"_ZN2nn3hid21GetMergedNmouseHandleEPNS0_12NmouseHandleE" => none::<u64>, c"merged mouse handle: 0, with no states";
    c"_ZN2nn3hid16GetNmouseTypeSetEPNS_4util10BitFlagSetILi32ENS0_10NmouseTypeEEENS0_12NmouseHandleE" => none::<u32>, c"mouse types: none";
    c"_ZN2nn3hid15GetNmouseStatesEPiPNS0_11NmouseStateEiNS0_12NmouseHandleE" => none::<u32>, c"mouse states: none";
    // The Joy-Con 2's mouse sensor (JCMS; Donkey Kong Bananza): GetJcmsStates returns 0 while its ring holds no samples
    c"_ZN2nn3hid14InitializeJcmsEPvm" => nothing, c"Joy-Con mouse sensor: no hid service; no sensor on the host";
    c"_ZN2nn3hid12FinalizeJcmsEv" => nothing, c"Joy-Con mouse sensor: nothing to release";
    c"_ZN2nn3hid13GetJcmsHandleERKjRKNS0_8JcmsTypeE" => sensor_handle, c"Joy-Con mouse sensor handle: npad id | type << 8, as the SDK makes it";
    c"_ZN2nn3hid9StartJcmsERKNS0_10JcmsHandleE" => nothing, c"Joy-Con mouse sensor: no sensor on the host";
    c"_ZN2nn3hid8StopJcmsERKNS0_10JcmsHandleE" => nothing, c"Joy-Con mouse sensor: no sensor on the host";
    c"_ZN2nn3hid13GetJcmsStatesEPNS0_9JcmsStateEiRKNS0_10JcmsHandleE" => zero, c"Joy-Con mouse sensor states: none (no sensor on the host)";
    // The pointer on top of those sensors (Fire Emblem Fortune's Weave initializes it at boot, main+0x650a24; Mario Kart World 1.8.0 imports its settings)
    c"_ZN2nn3hid16InitializeNmouseEPvmii" => nothing, c"Joy-Con mouse pointer: no hid service; no sensor on the host";
    c"_ZN2nn3hid16GetNmouseHandlesEPNS0_12NmouseHandleEij" => zero, c"Joy-Con mouse pointer handles: none (no sensor on the host)";
    c"_ZN2nn3hid32SetNmouseButtonConfigJoyLeftJcmsERKNS0_29NmouseButtonConfigJoyLeftJcmsE" => nothing, c"Joy-Con mouse pointer: no sensor on the host";
    c"_ZN2nn3hid33SetNmouseButtonConfigJoyRightJcmsERKNS0_30NmouseButtonConfigJoyRightJcmsE" => nothing, c"Joy-Con mouse pointer: no sensor on the host";
    c"_ZN2nn3hid22SetNmousePointerRangesEii" => nothing, c"Joy-Con mouse pointer range: no sensor on the host";
    c"_ZN2nn3hid19EnableNmousePointerENS0_12NmouseHandleEb" => zero, c"Joy-Con mouse pointer: no sensor on the host (false: no device)";
    c"_ZN2nn3hid24SetNmousePointerPositionENS0_12NmouseHandleEii" => zero, c"Joy-Con mouse pointer position: no sensor on the host (false: no device)";
    // The console's own six-axis sensor, the body's orientation in handheld mode (The Legend of Zelda: Breath of the Wild)
    c"_ZN2nn3hid28InitializeSevenSixAxisSensorEPvm" => succeed, c"console six-axis sensor initialization; not provided by the host";
    c"_ZN2nn3hid26FinalizeSevenSixAxisSensorEv" => succeed, c"console six-axis sensor";
    c"_ZN2nn3hid23StartSevenSixAxisSensorEv" => succeed, c"console six-axis sensor; not provided by the host";
    c"_ZN2nn3hid22StopSevenSixAxisSensorEv" => succeed, c"console six-axis sensor";
    c"_ZN2nn3hid32ResetSevenSixAxisSensorTimestampEv" => nothing, c"console six-axis sensor timestamp";
    c"_ZN2nn3hid27GetSevenSixAxisSensorStatesEPNS0_23SevenSixAxisSensorStateEi" => zero, c"console six-axis sensor states: 0 entries";
    c"_ZN2nn3hid26IsSevenSixAxisSensorAtRestEv" => one, c"console six-axis sensor at rest: yes (Super Mario Odyssey)";
    // and through the older calls (Super Mario Party 1.0.0, SDK 4.5.0, at boot)
    c"_ZN2nn3hid30InitializeConsoleSixAxisSensorEv" => nothing, c"console six-axis sensor initialization; not provided by the host";
    c"_ZN2nn3hid22GetSixAxisSensorHandleEPNS0_26ConsoleSixAxisSensorHandleE" => pn_hz_console_six_axis_handle, c"console six-axis sensor handle: the SDK's constant";
    c"_ZN2nn3hid18StartSixAxisSensorERKNS0_26ConsoleSixAxisSensorHandleE" => nothing, c"console six-axis sensor; not provided by the host";
    c"_ZN2nn3hid17StopSixAxisSensorERKNS0_26ConsoleSixAxisSensorHandleE" => nothing, c"console six-axis sensor";
    c"_ZN2nn3hid18InitializeDebugPadEv" => nothing, c"debug pad; the host has none";
    c"_ZN2nn3hid16GetDebugPadStateEPNS0_13DebugPadStateE" => debug_pad, c"debug pad state: not connected (all 0)";
    c"_ZN2nn3hid17GetDebugPadStatesEPNS0_13DebugPadStateEi" => all_sampled::<4>, c"debug pad state history: not connected (each 32-byte entry zeroed)";
    // The Poké Ball Plus (Pokémon Sword and Shield, SDK 7.3.2: a null read in hid::detail::SetPalmaBoostMode, sdk+0x238eb0, at the start). No npad reports its style,
    // so that the game never gets a handle, and every call on one fails
    c"_ZN2nn3hid17SetPalmaBoostModeEb" => nothing, c"Poké Ball Plus boost mode; the host has no Poké Ball Plus";
    c"_ZN2nn3hid24EnableAnyPalmaConnectionEv" => succeed, c"Poké Ball Plus pairing; the host has none";
    c"_ZN2nn3hid25DisableAnyPalmaConnectionEv" => succeed, c"Poké Ball Plus pairing; the host has none";
    c"_ZN2nn3hid24GetPalmaConnectionHandleEPNS0_21PalmaConnectionHandleERKj" => none_1st::<u64, NO_PALMA>, c"Poké Ball Plus connection handle: none connected";
    c"_ZN2nn3hid15InitializePalmaERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus initialization: fails, none connected";
    c"_ZN2nn3hid31BindPalmaOperationCompleteEventERKNS0_21PalmaConnectionHandleEPNS_2os15SystemEventTypeENS4_14EventClearModeE" => no_palma, c"Poké Ball Plus operation complete event: fails, none connected";
    c"_ZN2nn3hid21GetPalmaOperationInfoEPNS0_18PalmaOperationInfoERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus operation result: fails, none connected";
    c"_ZN2nn3hid17PlayPalmaActivityERKNS0_21PalmaConnectionHandleERKt" => no_palma, c"Poké Ball Plus activity: fails, none connected";
    c"_ZN2nn3hid18SetPalmaFrModeTypeERKNS0_21PalmaConnectionHandleERKNS0_15PalmaFrModeTypeE" => no_palma, c"Poké Ball Plus FR mode: fails, none connected";
    c"_ZN2nn3hid13ReadPalmaStepERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus step count: fails, none connected";
    c"_ZN2nn3hid15EnablePalmaStepERKNS0_21PalmaConnectionHandleEb" => no_palma, c"Poké Ball Plus step counting: fails, none connected";
    c"_ZN2nn3hid14ResetPalmaStepERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus step count reset: fails, none connected";
    c"_ZN2nn3hid27ReadPalmaApplicationSectionERKNS0_21PalmaConnectionHandleEim" => no_palma, c"Poké Ball Plus application section read: fails, none connected";
    c"_ZN2nn3hid28WritePalmaApplicationSectionERKNS0_21PalmaConnectionHandleEimRKNS0_35PalmaApplicationSectionAccessBufferE" => no_palma, c"Poké Ball Plus application section write: fails, none connected";
    c"_ZN2nn3hid19ReadPalmaUniqueCodeERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus unique code: fails, none connected";
    c"_ZN2nn3hid25SetPalmaUniqueCodeInvalidERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus unique code reset: fails, none connected";
    c"_ZN2nn3hid23WritePalmaActivityEntryERKNS0_21PalmaConnectionHandleERKtPKNS0_18PalmaActivityEntryE" => no_palma, c"Poké Ball Plus activity entry write: fails, none connected";
    c"_ZN2nn3hid28WritePalmaRgbLedPatternEntryERKNS0_21PalmaConnectionHandleERKtPKvm" => no_palma, c"Poké Ball Plus LED pattern write: fails, none connected";
    c"_ZN2nn3hid19WritePalmaWaveEntryERKNS0_21PalmaConnectionHandleERKNS0_12PalmaWaveSetERKtPKvmm" => no_palma, c"Poké Ball Plus sound write: fails, none connected";
    c"_ZN2nn3hid37GetPalmaDataBaseIdentificationVersionERKNS0_21PalmaConnectionHandleE" => no_palma, c"Poké Ball Plus database version: fails, none connected";
    c"_ZN2nn3hid37SetPalmaDataBaseIdentificationVersionERKNS0_21PalmaConnectionHandleEi" => no_palma, c"Poké Ball Plus database version: fails, none connected";
    c"_ZN2nn3hid19SuspendPalmaFeatureERKNS0_21PalmaConnectionHandleERKNS_4util10BitFlagSetILi32ENS0_12PalmaFeatureEEE" => no_palma, c"Poké Ball Plus feature suspension: fails, none connected";
    c"_ZN2nn3hid16ReadPalmaPlayLogERKNS0_21PalmaConnectionHandleERKt" => no_palma, c"Poké Ball Plus play log read: fails, none connected";
    c"_ZN2nn3hid17ResetPalmaPlayLogERKNS0_21PalmaConnectionHandleERKt" => no_palma, c"Poké Ball Plus play log reset: fails, none connected";
}
