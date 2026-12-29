// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on the device probes in engine/gfx/vk_android/vka_conformance.c.
//! Thermal zones and battery readings for the Vulkan conformance report.

use std::fs;
use std::path::Path;

fn read_number(path: &Path) -> Option<i64> {
    fs::read_to_string(path)
        .ok()?
        .split_ascii_whitespace()
        .next()?
        .parse()
        .ok()
}

fn temperature(mut zone: impl FnMut(u8, &str) -> Option<String>) -> f64 {
    for id in 0..16 {
        let Some(name) = zone(id, "type") else {
            continue;
        };
        if !["gpu", "GPU", "soc", "cpu"]
            .iter()
            .any(|kind| name.contains(kind))
        {
            continue;
        }
        let Some(value) = zone(id, "temp")
            .and_then(|s| s.split_ascii_whitespace().next()?.parse::<i64>().ok())
            .filter(|&v| v > 0)
        else {
            continue;
        };
        return if value > 1000 {
            value as f64 / 1000.0
        } else {
            value as f64
        };
    }
    0.0
}

/// Degrees Celsius of the first matching zone, zero when unavailable.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_temp_c() -> f64 {
    temperature(|id, file| {
        fs::read_to_string(format!("/sys/class/thermal/thermal_zone{id}/{file}")).ok()
    })
}

const BATTERY: &str = "/sys/class/power_supply/battery";

fn power(mut read: impl FnMut(&str) -> Option<i64>) -> f64 {
    let inputs = read("current_now")
        .filter(|&i| i != 0)
        .and_then(|i| read("voltage_now").filter(|&v| v > 0).map(|v| (i, v)));
    if let Some((current, voltage)) = inputs {
        let amps = (current as f64).abs() / 1e6;
        // Some devices report millivolts instead of microvolts.
        let volts = voltage as f64 / if voltage < 20000 { 1e3 } else { 1e6 };
        return amps * volts;
    }
    (read("power_now").unwrap_or_default() as f64).abs() / 1e6
}

/// Magnitude in watts, independent of the kernel's current sign convention.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_power_w() -> f64 {
    power(|field| read_number(&Path::new(BATTERY).join(field)))
}

fn battery_pct(value: i64, capacity: impl FnOnce() -> Option<i64>) -> i32 {
    let valid = |n: &i64| (0..=100).contains(n);
    Some(value)
        .filter(valid)
        .or_else(|| capacity().filter(valid))
        .unwrap_or(-1) as i32
}

/// The runner's battery percentage, otherwise the kernel's, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_battery_pct(value: i64) -> i32 {
    battery_pct(value, || read_number(&Path::new(BATTERY).join("capacity")))
}

fn charging(value: i64, status: impl FnOnce() -> String) -> bool {
    if value == 0 || value == 1 {
        return value == 1;
    }
    let status = status();
    status.starts_with("Charging") || status.starts_with("Full")
}

/// The runner's charging state, otherwise whether sysfs says Charging or Full.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_charging(value: i64) -> bool {
    charging(value, || {
        fs::read_to_string(Path::new(BATTERY).join("status")).unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_readable_positive_zone_wins() {
        assert_eq!(
            temperature(|id, file| Some(
                match (id, file) {
                    (0, "type") => "battery",
                    (1, "type") => "soc",
                    (1, "temp") => "-1",
                    (2, "type") => "GPU-0",
                    (2, "temp") => "41500\n",
                    _ => unreachable!(),
                }
                .into()
            )),
            41.5
        );
        assert_eq!(
            temperature(|_, key| Some(if key == "type" { "cpu" } else { "40" }.into())),
            40.0
        );
        assert_eq!(temperature(|_, _| None), 0.0);
    }

    #[test]
    fn both_voltage_units_and_fallback_power() {
        for voltage in [4000, 4_000_000] {
            assert_eq!(
                power(|key| match key {
                    "current_now" => Some(-750_000),
                    "voltage_now" => Some(voltage),
                    _ => unreachable!(),
                }),
                3.0
            );
        }
        assert_eq!(
            power(|key| Some(if key == "power_now" { -500_000 } else { 0 })),
            0.5
        );
        assert_eq!(power(|_| None), 0.0);
    }

    #[test]
    fn runner_values_take_precedence_only_when_valid() {
        assert_eq!(battery_pct(0, || unreachable!()), 0);
        assert_eq!(battery_pct(101, || Some(87)), 87);
        assert_eq!(battery_pct(-1, || Some(-10)), -1);
        assert!(!charging(0, || unreachable!()));
        assert!(charging(-1, || "Full\n".into()));
        assert!(!charging(5, || "Discharging\n".into()));
    }
}
