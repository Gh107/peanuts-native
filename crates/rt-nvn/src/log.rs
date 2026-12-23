// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The crate's log lines, in the form of the host's own (`LOG`, `engine/host/dm.h`).

use std::io::Write;

/// One write per line, so that C's lines do not land in the middle of it.
pub(crate) fn log(line: std::fmt::Arguments) {
    let _ = std::io::stderr().write_all(format!("[dm] {line}\n").as_bytes());
}
