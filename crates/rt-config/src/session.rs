// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Per-launch user/session context (`PnLaunchSession`) that stays outside `.pnk` game kits.

use std::panic::catch_unwind;

/// Active console language handed to the guest (`nn::settings::LanguageCode`).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnGameLanguage {
    Ja = 0,
    EnUs = 1,
    Fr = 2,
    De = 3,
    It = 4,
    Es = 5,
    ZhHans = 6,
    Ko = 7,
    Nl = 8,
    Pt = 9,
    Ru = 10,
    ZhHant = 11,
    EnGb = 12,
    FrCa = 13,
    Es419 = 14,
}

/// Local wireless / IP co-op mode (`DM_COOP`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnCoopMode {
    Off = 0,
    Auto = 1,
    Host = 2,
    Join = 3,
}

/// Controller face-button mapping convention.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnControllerLayout {
    Switch = 0,
    Labelled = 1,
    Custom = 2,
}

/// Boot-time session context owned by the launcher / user profile (never stored in `.pnk` kits).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnLaunchSession {
    pub language: PnGameLanguage,
    pub user_uid_lo: u64,
    pub user_uid_hi: u64,
    pub dlc_owned: bool,
    pub cheats_enabled: bool,
    pub coop_mode: PnCoopMode,
    pub coop_port: u16,
    pub coop_internet: bool,
    pub coop_tcp: bool,
    pub coop_discovery: bool,
    pub coop_mods_hash: u64,
    pub online_enabled: bool,
    pub res_scale_pct: u16,
    pub time_offset_secs: i64,
    pub fixed_time_unix: i64,
    pub has_fixed_time: bool,
    pub controller_layout: PnControllerLayout,
    pub rumble_enabled: bool,
    pub amiibo_enabled: bool,
    pub audio_follow_enabled: bool,
    pub companion_requested: bool,
}

impl Default for PnLaunchSession {
    fn default() -> Self {
        Self {
            language: PnGameLanguage::EnUs,
            user_uid_lo: 1,
            user_uid_hi: 0,
            dlc_owned: true,
            cheats_enabled: false,
            coop_mode: PnCoopMode::Off,
            coop_port: 0,
            coop_internet: false,
            coop_tcp: false,
            coop_discovery: false,
            coop_mods_hash: 0,
            online_enabled: false,
            res_scale_pct: 100,
            time_offset_secs: 0,
            fixed_time_unix: 0,
            has_fixed_time: false,
            controller_layout: PnControllerLayout::Switch,
            rumble_enabled: true,
            amiibo_enabled: false,
            audio_follow_enabled: false,
            companion_requested: false,
        }
    }
}

/// Constructs a default `PnLaunchSession` with offline/single-player defaults.
#[unsafe(no_mangle)]
pub extern "C" fn pn_launch_session_default() -> PnLaunchSession {
    catch_unwind(PnLaunchSession::default).unwrap_or_default()
}
