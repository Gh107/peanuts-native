// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Dual-screen mode cycling (`COMPANION | LIVE_CROP | APPS`) and declarative kit crop presets.

/// Active mode for a secondary display when running a game.
///
/// Matches `dev.peanuts.companion.DualScreenMode` code-for-code and transition-for-transition.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnDualScreenMode {
    Companion = 0,
    LiveCrop = 1,
    Apps = 2,
}

impl PnDualScreenMode {
    /// Converts a raw ABI code into a [`PnDualScreenMode`].
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Companion),
            1 => Some(Self::LiveCrop),
            2 => Some(Self::Apps),
            _ => None,
        }
    }

    /// Returns the next mode in the cycle given which optional views are available.
    ///
    /// `Apps` is always available:
    /// - `(true, true)`: `Companion -> LiveCrop -> Apps -> Companion`
    /// - `(true, false)`: `Companion -> Apps -> Companion` (`LiveCrop -> Apps`)
    /// - `(false, true)`: `LiveCrop -> Apps -> LiveCrop` (`Companion -> LiveCrop`)
    /// - `(false, false)`: always `Apps`
    pub const fn next(self, has_companion: bool, has_live_crop: bool) -> Self {
        match (has_companion, has_live_crop, self) {
            (true, true, Self::Companion) => Self::LiveCrop,
            (true, true, Self::LiveCrop) => Self::Apps,
            (true, true, Self::Apps) => Self::Companion,
            (true, false, Self::Companion) => Self::Apps,
            (true, false, Self::LiveCrop) => Self::Apps,
            (true, false, Self::Apps) => Self::Companion,
            (false, true, Self::Companion) => Self::LiveCrop,
            (false, true, Self::LiveCrop) => Self::Apps,
            (false, true, Self::Apps) => Self::LiveCrop,
            (false, false, _) => Self::Apps,
        }
    }
}

/// Declarative live-crop preset parsed from `.pnk` / companion config lines.
#[derive(Clone, Debug, PartialEq)]
pub struct PnLiveCropPreset {
    pub id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub aspect_fit: bool,
}

fn is_valid_preset_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 64 || id == "." || id == ".." {
        return false;
    }
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

impl PnLiveCropPreset {
    /// Validates identifier syntax, finite normalized floats, positive size, and `[0.0, 1.0]` bounds.
    pub fn is_valid(&self) -> bool {
        if !is_valid_preset_id(&self.id) {
            return false;
        }
        if !self.x.is_finite() || !self.y.is_finite() || !self.w.is_finite() || !self.h.is_finite()
        {
            return false;
        }
        if self.w <= 0.0 || self.h <= 0.0 || self.x < 0.0 || self.y < 0.0 {
            return false;
        }
        // Allow up to ~2 ULPs of f32 rounding so decimal sums like 0.8_f32 + 0.2_f32 pass.
        const NORM_EPS: f64 = 2.5e-7;
        let x_end = f64::from(self.x) + f64::from(self.w);
        let y_end = f64::from(self.y) + f64::from(self.h);
        x_end <= 1.0 + NORM_EPS && y_end <= 1.0 + NORM_EPS
    }
}

fn next_token(rest: &str) -> Option<(&str, &str)> {
    let trimmed = rest.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let end = trimmed
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(trimmed.len());
    Some((&trimmed[..end], &trimmed[end..]))
}

/// Parses one declarative crop preset line:
/// `crop <id> <x> <y> <w> <h> [fit|fill] [label...]`
///
/// Blank lines and `#` comment lines return `None`.
pub fn parse_crop_preset_line(line: &str) -> Option<PnLiveCropPreset> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (kw, rest) = next_token(trimmed)?;
    if kw != "crop" {
        return None;
    }
    let (id, rest) = next_token(rest)?;
    let (xs, rest) = next_token(rest)?;
    let (ys, rest) = next_token(rest)?;
    let (ws, rest) = next_token(rest)?;
    let (hs, rest) = next_token(rest)?;

    let x = xs.parse::<f32>().ok()?;
    let y = ys.parse::<f32>().ok()?;
    let x = if x == 0.0 { 0.0 } else { x };
    let y = if y == 0.0 { 0.0 } else { y };
    let w = ws.parse::<f32>().ok()?;
    let h = hs.parse::<f32>().ok()?;

    let (aspect_fit, label_rest) = match next_token(rest) {
        Some(("fit", after)) => (true, after),
        Some(("fill", after)) => (false, after),
        _ => (true, rest),
    };

    let preset = PnLiveCropPreset {
        id: id.to_owned(),
        label: label_rest.trim().to_owned(),
        x,
        y,
        w,
        h,
        aspect_fit,
    };
    preset.is_valid().then_some(preset)
}

/// Advances a raw [`PnDualScreenMode`] code through the available modes.
///
/// cbindgen:ignore
#[unsafe(no_mangle)]
pub extern "C" fn pn_companion_dual_mode_next(
    current: u32,
    has_companion: bool,
    has_live_crop: bool,
) -> u32 {
    let mode = PnDualScreenMode::from_u32(current).unwrap_or(PnDualScreenMode::Apps);
    mode.next(has_companion, has_live_crop) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_u32_roundtrip() {
        assert_eq!(PnDualScreenMode::from_u32(0), Some(PnDualScreenMode::Companion));
        assert_eq!(PnDualScreenMode::from_u32(1), Some(PnDualScreenMode::LiveCrop));
        assert_eq!(PnDualScreenMode::from_u32(2), Some(PnDualScreenMode::Apps));
        assert_eq!(PnDualScreenMode::from_u32(3), None);
        assert_eq!(PnDualScreenMode::from_u32(u32::MAX), None);
    }

    #[test]
    fn next_covers_all_flag_combinations() {
        use PnDualScreenMode::{Apps, Companion, LiveCrop};

        // (true, true): Companion -> LiveCrop -> Apps -> Companion
        assert_eq!(Companion.next(true, true), LiveCrop);
        assert_eq!(LiveCrop.next(true, true), Apps);
        assert_eq!(Apps.next(true, true), Companion);

        // (true, false): Companion -> Apps -> Companion; LiveCrop -> Apps
        assert_eq!(Companion.next(true, false), Apps);
        assert_eq!(LiveCrop.next(true, false), Apps);
        assert_eq!(Apps.next(true, false), Companion);

        // (false, true): LiveCrop -> Apps -> LiveCrop; Companion -> LiveCrop
        assert_eq!(Companion.next(false, true), LiveCrop);
        assert_eq!(LiveCrop.next(false, true), Apps);
        assert_eq!(Apps.next(false, true), LiveCrop);

        // (false, false): always Apps
        assert_eq!(Companion.next(false, false), Apps);
        assert_eq!(LiveCrop.next(false, false), Apps);
        assert_eq!(Apps.next(false, false), Apps);
    }

    #[test]
    fn abi_next_matches_enum_and_handles_unknown() {
        assert_eq!(pn_companion_dual_mode_next(0, true, true), 1);
        assert_eq!(pn_companion_dual_mode_next(1, true, true), 2);
        assert_eq!(pn_companion_dual_mode_next(2, true, true), 0);
        assert_eq!(pn_companion_dual_mode_next(99, true, true), 0);
        assert_eq!(pn_companion_dual_mode_next(99, false, true), 1);
        assert_eq!(pn_companion_dual_mode_next(99, false, false), 2);
    }

    #[test]
    fn parse_valid_and_invalid_crop_preset_lines() {
        let fit = parse_crop_preset_line("crop minimap 0.75 0.0 0.25 0.25 fit Mini Map")
            .expect("valid fit preset");
        assert_eq!(fit.id, "minimap");
        assert_eq!(fit.label, "Mini Map");
        assert!(fit.aspect_fit);
        assert!(fit.is_valid());

        let fill = parse_crop_preset_line("  crop hud_1 0.0 0.8 1.0 0.2 fill Status Bar  ")
            .expect("valid fill preset");
        assert_eq!(fill.id, "hud_1");
        assert_eq!(fill.label, "Status Bar");
        assert!(!fill.aspect_fit);

        let default_fit =
            parse_crop_preset_line("crop radar-a 0.5 0.5 0.5 0.5 Radar View").expect("default fit");
        assert!(default_fit.aspect_fit);
        assert_eq!(default_fit.label, "Radar View");

        let bare = parse_crop_preset_line("crop top 0 0 1 0.5").expect("bare preset");
        assert!(bare.aspect_fit);
        assert_eq!(bare.label, "");

        let neg_zero =
            parse_crop_preset_line("crop origin -0.0 -0.0 0.5 0.5").expect("normalized -0.0");
        assert_eq!(neg_zero.x.to_bits(), 0.0_f32.to_bits());
        assert_eq!(neg_zero.y.to_bits(), 0.0_f32.to_bits());

        for bad in [
            "",
            "   ",
            "# crop comment 0 0 1 1",
            "other minimap 0 0 1 1",
            "crop bad!id 0 0 0.5 0.5",
            "crop .. 0 0 0.5 0.5",
            "crop a 0.0 0.0 0.0 0.5",
            "crop a 0.0 0.0 -0.1 0.5",
            "crop a -0.1 0.0 0.5 0.5",
            "crop a 0.8 0.0 0.5 0.5",
            "crop a 0.0 0.8 0.5 0.5",
            "crop a NaN 0.0 0.5 0.5",
            "crop a 0.0 inf 0.5 0.5",
            "crop only_three 0.0 0.0 0.5",
        ] {
            assert_eq!(parse_crop_preset_line(bad), None, "expected None for {bad:?}");
        }
    }
}
