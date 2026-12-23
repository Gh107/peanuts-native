// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What sets one NVN generation apart from another, as values.
//!
//! The rest of the crate holds what they share: how long an object lives, the pools' numbering, what a record is and when a
//! copy is made. Where the generations differ it asks a [`Generation`] and has no case of its own, so a generation is one
//! file here and could live in a crate of its own.
//!
//! A generation's command format and object layouts are `rt-ir`'s, its memory pattern `rt-texture`'s.

mod nvn;
mod nvn2;

use crate::device_info::{PnNvnDeviceFrom, PnNvnVersion};
use std::ops::{Range, RangeInclusive};

pub(crate) struct Generation {
    pub device: Device,
    pub section: Section,
}

/// What the device answers.
pub(crate) struct Device {
    /// The items from 0 up; 0 and 1 are the newest API version known.
    pub items: &'static [i32],
    /// Where the items' values come from.
    pub from: PnNvnDeviceFrom,
    /// An item after the table's end, and its value.
    pub later: Option<(u32, i32)>,
    /// The items that name the newest GPU code the host can translate.
    pub gpu_code: &'static [u32],
    /// Answers for an item the device reads from its GPU at run time ([`RUN_TIME`]).
    pub stand_in: Option<&'static Device>,
    /// The API version of older SDKs, by the SDK's major version.
    pub old_api: Option<(RangeInclusive<i32>, PnNvnVersion)>,
    /// How the log names it after the SDK.
    pub name: &'static str,
}

/// An item not knowable from the binary.
pub(crate) const RUN_TIME: i32 = -1;

/// A shader's control section.
pub(crate) struct Section {
    /// The bytes in the shader key.
    pub key: u32,
    /// Where the section says its own length, and the lengths that shorten the key to it.
    pub own_length: Option<(usize, Range<u32>)>,
    /// Where the code area's length is.
    pub code_length: usize,
    /// The bytes the key takes as zeros; none: those the game's profile names.
    pub zeros: Option<Range<usize>>,
    /// The bytes a dump keeps.
    pub whole: u32,
}

impl Generation {
    /// The one the game's sdk was built for.
    pub fn of_console(second: bool) -> &'static Self {
        if second { &nvn2::NVN2 } else { &nvn::NVN }
    }

    /// The one a control section starts as (its first two words), whatever the console.
    pub fn of_section(start: [u32; 2]) -> &'static Self {
        if start == nvn2::SECTION_START {
            &nvn2::NVN2
        } else {
            &nvn::NVN
        }
    }
}
