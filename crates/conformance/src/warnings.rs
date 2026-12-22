// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

/// Caller-provided warning sink. Library code only records warnings here; the
/// CLI binary decides where and when to print them.
///
/// Immediate warnings correspond to `testlab.py`'s `_warn()` calls (unknown
/// scenario ids and version mismatches). Deferred warnings correspond to the
/// Legacy-report warning kept until the run is formatted.
/// judging.
#[derive(Clone, Debug, Default)]
pub struct WarningSink {
    immediate: Vec<String>,
    deferred: Vec<String>,
}

impl WarningSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a `testlab: warning: ...` message.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.immediate.push(message.into());
    }

    /// Record a deferred warning once per distinct message.
    pub fn warn_deferred(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.deferred.iter().any(|existing| existing == &message) {
            self.deferred.push(message);
        }
    }

    pub fn immediate(&self) -> &[String] {
        &self.immediate
    }

    pub fn deferred(&self) -> &[String] {
        &self.deferred
    }

    pub fn is_empty(&self) -> bool {
        self.immediate.is_empty() && self.deferred.is_empty()
    }
}
