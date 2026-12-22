// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::fmt;
use std::path::Path;

/// Bad input: unreadable/invalid report, scenarios file, known file or baseline.
#[derive(Debug, Clone)]
pub struct InputError {
    message: String,
}

impl InputError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InputError {}

pub fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
