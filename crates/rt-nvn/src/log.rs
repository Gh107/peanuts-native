// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The crate's log lines, in the form of the host's own (`LOG`, `engine/host/dm.h`).

use std::fmt;
use std::io::Write;

/// One write per line, so that C's lines do not land in the middle of it.
pub(crate) fn log(line: std::fmt::Arguments) {
    let _ = std::io::stderr().write_all(format!("[dm] {line}\n").as_bytes());
}

/// A number as C's `%#x` prints it: 0 without the prefix.
#[derive(Clone, Copy)]
pub(crate) struct Hex(pub u64);

impl fmt::LowerHex for Hex {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.0 == 0 {
            return fmt::Display::fmt(&0, f);
        }
        fmt::LowerHex::fmt(&self.0, f)
    }
}

impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self:#x}")
    }
}
