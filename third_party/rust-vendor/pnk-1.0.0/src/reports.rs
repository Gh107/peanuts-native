// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Test reports of a kit (`tests.toml`, `pnk-tests/1`): what GPU and driver a game ran on, one name for each, and how far that
//! says a game version was tried. The reports stay with the catalog; the feed carries what comes out of them.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use pnk_format::{BuildStatus, CompatStatus, DeviceReport};
use serde::Serialize;

use crate::feed::{KitBuild, KitGpu, compare_versions};

/// The groups [`gpu_name`] sorts GPUs into.
pub const GPU_GROUPS: &[&str] = &[
    "adreno-8xx",
    "adreno-7xx",
    "adreno-6xx",
    "mali",
    "xclipse",
    "powervr",
    "other",
];

/// The kinds [`driver_kind`] and [`driver_kind_of_id`] sort drivers into.
pub const DRIVER_KINDS: &[&str] = &[
    "turnip",
    "qualcomm",
    "panvk",
    "arm",
    "samsung",
    "radv",
    "imagination",
    "other",
];

/// The least minutes of play of a report that makes a game version verified.
pub const VERIFIED_MINUTES: f64 = 10.0;

/// A GPU by the name reports use, and its group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GpuName {
    pub model: String,
    pub group: &'static str,
}

/// The model and group of a GPU by the name Android or its driver gives: `Turnip Adreno (TM) 740` is an `Adreno 740`,
/// `Mali-G57 MC4` a `Mali-G57`. A model comes out as it went in. A GPU of another make keeps its name, in the group `other`.
pub fn gpu_name(raw: &str) -> GpuName {
    let plain = raw
        .replace("(TM)", " ")
        .replace("(R)", " ")
        .replace(['\u{2122}', '\u{ae}'], " ");
    let words: Vec<&str> = plain.split_whitespace().collect();
    let name = |model: String, group| GpuName { model, group };
    let after = |make: &str| {
        let at = words.iter().position(|w| w.eq_ignore_ascii_case(make))?;
        words.get(at + 1).copied()
    };
    if let Some(w) = after("adreno") {
        let number: String = w.chars().take_while(char::is_ascii_digit).collect();
        return match (number.len(), number.as_bytes().first()) {
            (3, Some(b'8')) => name(format!("Adreno {number}"), "adreno-8xx"),
            (3, Some(b'7')) => name(format!("Adreno {number}"), "adreno-7xx"),
            (3, Some(b'6')) => name(format!("Adreno {number}"), "adreno-6xx"),
            (3, _) => name(format!("Adreno {number}"), "other"),
            _ => name(format!("Adreno {w}"), "other"),
        };
    }
    // Mali-G57 MC4, Mali G57, Mali-G720-Immortalis MC12, Immortalis-G925: the G number is the model, the count of cores is not.
    let parts: Vec<&str> = words
        .iter()
        .flat_map(|w| w.split('-'))
        .filter(|p| !p.is_empty())
        .collect();
    let has = |make: &str| parts.iter().any(|p| p.eq_ignore_ascii_case(make));
    if has("mali") || has("immortalis") {
        let make = if has("immortalis") { "Immortalis" } else { "Mali" };
        let number = parts.iter().find(|p| {
            let (letter, digits) = p.split_at(p.chars().next().map_or(0, char::len_utf8));
            matches!(letter, "G" | "g" | "T" | "t") && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        });
        return match number {
            Some(n) => name(format!("{make}-{}", n.to_ascii_uppercase()), "mali"),
            None => name(make.into(), "mali"),
        };
    }
    if let Some(w) = after("xclipse") {
        return name(format!("Xclipse {w}"), "xclipse");
    }
    if words
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("powervr") || w.eq_ignore_ascii_case("img"))
    {
        let model = words[1..].iter().rfind(|w| w.bytes().any(|b| b.is_ascii_digit()));
        return name(
            model.map_or("PowerVR".into(), |m| format!("PowerVR {}", m.to_ascii_uppercase())),
            "powervr",
        );
    }
    name(words.join(" "), "other")
}

/// The kind of a Vulkan driver by its `VkDriverId`, the surest sign of it.
pub fn driver_kind_of_id(id: u32) -> &'static str {
    match id {
        3 => "radv",             // MESA_RADV, on Xclipse
        7 | 25 => "imagination", // IMAGINATION_PROPRIETARY, IMAGINATION_OPEN_SOURCE_MESA
        8 => "qualcomm",         // QUALCOMM_PROPRIETARY
        9 => "arm",              // ARM_PROPRIETARY
        18 => "turnip",          // MESA_TURNIP
        20 => "panvk",           // MESA_PANVK
        21 => "samsung",         // SAMSUNG_PROPRIETARY
        _ => "other",
    }
}

/// The kind of a driver by a text that names it, such as `Turnip 27.0.0-R2` or `Qualcomm 512.676`.
pub fn driver_kind(text: &str) -> &'static str {
    let text = text.to_ascii_lowercase();
    let word = |list: &[&str]| {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| list.contains(&w))
    };
    // Turnip first: its texts name the Adreno it runs on, and builds of it have names of their own.
    if word(&["turnip", "purplevk", "freedreno"]) {
        "turnip"
    } else if word(&["panvk", "panfrost"]) {
        "panvk"
    } else if word(&["radv"]) {
        "radv"
    } else if word(&["qualcomm", "adreno"]) {
        "qualcomm"
    } else if word(&["samsung", "xclipse"]) {
        "samsung"
    } else if word(&["imagination", "powervr"]) {
        "imagination"
    } else if word(&["arm", "mali", "immortalis"]) {
        "arm"
    } else {
        "other"
    }
}

/// What one report says of the game version it names, for a kit of `kit_version`; `None` for a report of a later kit.
///
/// Played is `supported`, started `experimental`. `verified` takes a run of exactly this kit, [`VERIFIED_MINUTES`] and a log.
pub fn report_status(r: &DeviceReport, kit_version: &str) -> Option<BuildStatus> {
    let kit = r.kit_version.as_deref().map(|v| compare_versions(v, kit_version));
    if kit == Some(Ordering::Greater) {
        return None;
    }
    let proven = kit == Some(Ordering::Equal)
        && r.minutes.is_some_and(|m| m >= VERIFIED_MINUTES)
        && r.log.as_deref().is_some_and(|l| l.starts_with("https://"));
    Some(match r.status {
        CompatStatus::Perfect | CompatStatus::Playable | CompatStatus::Ingame if proven => BuildStatus::Verified,
        CompatStatus::Perfect | CompatStatus::Playable | CompatStatus::Ingame => BuildStatus::Supported,
        CompatStatus::Menus | CompatStatus::Boots => BuildStatus::Experimental,
        CompatStatus::Broken => BuildStatus::Broken,
        _ => return None,
    })
}

/// How far a status is from nothing known. Broken is known, and less than anything that runs.
fn rank(s: BuildStatus) -> u8 {
    match s {
        BuildStatus::Verified => 4,
        BuildStatus::Supported => 3,
        BuildStatus::Experimental => 2,
        BuildStatus::Broken => 1,
        _ => 0,
    }
}

/// A report with what it says of the kit at hand.
type Rated<'a> = (&'a DeviceReport, BuildStatus);

/// The report that decides for one GPU and driver, with its status: the newest when it says broken, else the best of those that
/// ran, of two alike the newer. A report without a date is older than any with one; of one day, the later in the file is newer.
fn deciding(mut reports: Vec<Rated<'_>>) -> Option<Rated<'_>> {
    reports.sort_by(|a, b| a.0.tested_on.cmp(&b.0.tested_on));
    let newest = *reports.last()?;
    if newest.1 == BuildStatus::Broken {
        return Some(newest);
    }
    reports.into_iter().max_by_key(|r| rank(r.1))
}

impl KitBuild {
    /// What `reports` say of one game version of a kit of `kit_version`: by GPU and driver, and the best of all of them. A report
    /// that names no GPU or no driver counts for the game version only.
    pub fn from_reports(game_version: &str, kit_version: &str, reports: &[DeviceReport]) -> Self {
        // By group in GPU_GROUPS' order, then by model and driver; what has no GPU goes by its device.
        let mut by_gpu: BTreeMap<(usize, String, String), Vec<Rated<'_>>> = BTreeMap::new();
        for r in reports.iter().filter(|r| r.game_version == game_version) {
            let Some(status) = report_status(r, kit_version) else {
                continue;
            };
            let key = match (&r.gpu, &r.driver) {
                (Some(gpu), Some(driver)) => {
                    let gpu = gpu_name(gpu);
                    let group = GPU_GROUPS
                        .iter()
                        .position(|g| *g == gpu.group)
                        .unwrap_or(GPU_GROUPS.len());
                    (group, gpu.model, driver_kind(driver).to_string())
                }
                _ => (usize::MAX, r.device.clone(), r.driver.clone().unwrap_or_default()),
            };
            by_gpu.entry(key).or_default().push((r, status));
        }
        let mut build = Self::new(game_version, BuildStatus::Untested);
        for ((group, model, driver), reports) in by_gpu {
            let Some((r, status)) = deciding(reports) else {
                continue;
            };
            if rank(status) > rank(build.status) {
                build.status = status;
            }
            if let Some(group) = GPU_GROUPS.get(group) {
                build.gpus.push(KitGpu {
                    gpu: model,
                    group: (*group).to_string(),
                    driver,
                    status,
                    tested_on: r.tested_on.clone(),
                    app_version: r.app_version.clone(),
                });
            }
        }
        build
    }
}

#[cfg(test)]
mod tests {
    use pnk_format::parse_test_reports;

    use super::*;

    #[test]
    fn a_gpu_has_one_name_however_the_phone_says_it() {
        for (raw, model, group) in [
            ("Adreno (TM) 740", "Adreno 740", "adreno-7xx"),
            ("Turnip Adreno (TM) 740", "Adreno 740", "adreno-7xx"),
            ("Adreno 830v2", "Adreno 830", "adreno-8xx"),
            ("Adreno (TM) 650", "Adreno 650", "adreno-6xx"),
            ("Adreno (TM) 540", "Adreno 540", "other"),
            ("Adreno X1-85", "Adreno X1-85", "other"),
            ("Mali-G57 MC4", "Mali-G57", "mali"),
            ("Mali G610", "Mali-G610", "mali"),
            ("Mali-G720-Immortalis MC12", "Immortalis-G720", "mali"),
            ("Immortalis-G925", "Immortalis-G925", "mali"),
            ("Samsung Xclipse 940", "Xclipse 940", "xclipse"),
            ("PowerVR B-Series BXM-8-256", "PowerVR BXM-8-256", "powervr"),
            ("IMG DXT-48-1536", "PowerVR DXT-48-1536", "powervr"),
            ("  Tegra   X1 ", "Tegra X1", "other"),
            ("", "", "other"),
        ] {
            let got = gpu_name(raw);
            assert_eq!((got.model.as_str(), got.group), (model, group), "{raw:?}");
            assert_eq!(gpu_name(&got.model), got, "the name of a name is itself");
            assert!(GPU_GROUPS.contains(&got.group));
        }
    }

    #[test]
    fn a_driver_has_one_kind_by_text_and_by_id() {
        for (text, id, kind) in [
            ("Turnip 27.0.0-R2", 18, "turnip"),
            ("PurpleVK 27.0.0-devel (git-4679de8e41)", 18, "turnip"),
            ("turnip Mesa driver, Adreno 740", 18, "turnip"),
            ("Qualcomm 512.676", 8, "qualcomm"),
            ("Qualcomm Technologies Inc. Adreno Vulkan Driver", 8, "qualcomm"),
            ("PanVK 26.1", 20, "panvk"),
            ("Mali-G720 r49p1", 9, "arm"),
            ("ARM r44", 9, "arm"),
            ("Samsung 24.0", 21, "samsung"),
            ("RADV 26.1, Samsung Xclipse 940", 3, "radv"),
            ("Imagination 24.2", 7, "imagination"),
            ("arm64 build", 0, "other"),
            ("", 13, "other"),
        ] {
            assert_eq!(driver_kind(text), kind, "{text:?}");
            assert_eq!(driver_kind_of_id(id), kind, "{text:?}");
            assert!(DRIVER_KINDS.contains(&kind));
        }
    }

    fn reports(rows: &[&str]) -> Vec<DeviceReport> {
        let mut t = String::from("format = \"pnk-tests/1\"\n");
        for r in rows {
            t += &format!("[[device_reports]]\ndevice = \"D\"\n{}\n", r.replace("; ", "\n"));
        }
        parse_test_reports(t.as_bytes()).unwrap()
    }

    const ADRENO: &str = "gpu = \"Adreno 740\"; driver = \"Turnip 27\"; game_version = \"1.0\"";
    const LOG: &str = "log = \"https://example.com/a.log\"";

    /// The status of the one GPU these reports name, for kit 1.2.0.
    fn one(rows: &[String]) -> BuildStatus {
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let b = KitBuild::from_reports("1.0", "1.2.0", &reports(&rows));
        assert_eq!(b.gpus.len(), 1, "{b:?}");
        assert_eq!(b.gpus[0].status, b.status);
        b.status
    }

    #[test]
    fn verified_takes_this_kit_ten_minutes_and_a_log() {
        let row = |kit: &str, minutes: &str, log: &str| {
            one(&[format!(
                "{ADRENO}; status = \"playable\"; kit_version = \"{kit}\"; minutes = {minutes}; {log}"
            )])
        };
        assert_eq!(row("1.2.0", "10", LOG), BuildStatus::Verified);
        assert_eq!(row("1.2.0", "9.5", LOG), BuildStatus::Supported);
        assert_eq!(row("1.2.0", "40", ""), BuildStatus::Supported);
        assert_eq!(row("1.1.0", "40", LOG), BuildStatus::Supported);
        assert_eq!(
            one(&[format!("{ADRENO}; status = \"menus\"")]),
            BuildStatus::Experimental
        );
        // A run of a later kit says nothing about this one.
        let later = [format!("{ADRENO}; status = \"playable\"; kit_version = \"1.3.0\"")];
        let b = KitBuild::from_reports("1.0", "1.2.0", &reports(&[later[0].as_str()]));
        assert_eq!((b.status, b.gpus.len()), (BuildStatus::Untested, 0));
    }

    #[test]
    fn the_newest_report_decides_when_it_says_broken() {
        let row = |status: &str, day: &str| {
            let day = if day.is_empty() {
                String::new()
            } else {
                format!("; tested_on = \"{day}\"")
            };
            format!("{ADRENO}; status = \"{status}\"{day}")
        };
        use BuildStatus::{Broken, Experimental, Supported};
        assert_eq!(
            one(&[row("playable", "2026-12-01"), row("broken", "2026-12-20")]),
            Broken
        );
        assert_eq!(
            one(&[row("broken", "2026-12-20"), row("playable", "2026-12-01")]),
            Broken
        );
        assert_eq!(
            one(&[row("broken", "2026-12-01"), row("boots", "2026-12-20")]),
            Experimental
        );
        assert_eq!(
            one(&[row("playable", "2026-12-01"), row("boots", "2026-12-20")]),
            Supported
        );
        // Of one day the later in the file; without a date before every other.
        assert_eq!(
            one(&[row("broken", "2026-12-20"), row("ingame", "2026-12-20")]),
            Supported
        );
        assert_eq!(one(&[row("ingame", "2026-12-20"), row("broken", "")]), Supported);
        assert_eq!(one(&[row("ingame", ""), row("broken", "")]), Broken);
    }

    #[test]
    fn each_gpu_and_driver_counts_for_itself_and_the_best_for_the_game() {
        let rows = reports(&[
            "gpu = \"Mali-G57\"; driver = \"Mali r49\"; game_version = \"1.0\"; status = \"boots\"",
            "gpu = \"Adreno 740\"; driver = \"Qualcomm 512\"; game_version = \"1.0\"; status = \"broken\"; tested_on = \"2026-12-20\"",
            "gpu = \"Adreno 740\"; driver = \"PurpleVK 27\"; game_version = \"1.0\"; status = \"ingame\"; app_version = \"0.2.3\"",
            "game_version = \"1.1\"; status = \"playable\"",
            "gpu = \"Adreno 740\"; driver = \"Qualcomm\"; game_version = \"1.2\"; status = \"broken\"",
        ]);
        let b = KitBuild::from_reports("1.0", "1.0.0", &rows);
        let seen: Vec<_> = b
            .gpus
            .iter()
            .map(|g| (g.gpu.as_str(), g.driver.as_str(), g.status))
            .collect();
        assert_eq!(
            seen,
            [
                ("Adreno 740", "qualcomm", BuildStatus::Broken),
                ("Adreno 740", "turnip", BuildStatus::Supported),
                ("Mali-G57", "arm", BuildStatus::Experimental),
            ]
        );
        assert_eq!(b.status, BuildStatus::Supported);
        assert_eq!(b.gpus[1].app_version.as_deref(), Some("0.2.3"));
        // No GPU named: the game version was played, on nothing that can be said.
        let b = KitBuild::from_reports("1.1", "1.0.0", &rows);
        assert_eq!((b.status, b.gpus.len()), (BuildStatus::Supported, 0));
        assert_eq!(
            KitBuild::from_reports("1.2", "1.0.0", &rows).status,
            BuildStatus::Broken
        );
        assert_eq!(
            KitBuild::from_reports("9", "1.0.0", &rows).status,
            BuildStatus::Untested
        );
    }
}
