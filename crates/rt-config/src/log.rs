// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Log lines in the form of the host's own (`LOG`, `engine/host/dm.h`).

use std::fmt;
use std::io::Write;

/// One write per line, so that C's lines do not land in the middle of it.
pub fn log(line: std::fmt::Arguments) {
    let _ = std::io::stderr().write_all(format!("[dm] {line}\n").as_bytes());
}

/// The lines of a step that holds a lock, to be written when it is free.
#[derive(Default)]
pub struct Lines(Vec<String>);

impl Lines {
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    pub fn say(&mut self, line: fmt::Arguments) {
        self.0.push(line.to_string());
    }

    pub fn write(self) {
        self.0.iter().for_each(|line| log(format_args!("{line}")));
    }
}

/// A number as C's `%#x` prints it: 0 without the prefix.
#[derive(Clone, Copy)]
pub struct Hex(pub u64);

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
