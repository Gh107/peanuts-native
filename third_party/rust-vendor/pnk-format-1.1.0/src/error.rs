//! Structured error type for `.pnk` parsing and verification.

use std::fmt;

/// Error with a stable category code matching `pnk-1.md` section 13.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub struct PnkError {
    pub code: String,
    pub message: String,
    /// The file has a word of the format this library does not know.
    unknown_word: bool,
}

/// The [`PnkError::code`] of a kit that uses something this library does not know and names an app feature it needs.
pub const NEEDS_NEWER_APP: &str = "needs_newer_app";

impl PnkError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            unknown_word: false,
        }
    }

    /// An error for a word a later version of the format may have added: a kind of patch, a module.
    #[doc(hidden)]
    pub fn unknown_word(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            unknown_word: true,
            ..Self::new(code, message)
        }
    }

    #[doc(hidden)]
    pub fn is_unknown_word(&self) -> bool {
        self.unknown_word
    }

    /// This error for a kit with these `[abi]` rows: an unknown word in a kit that names features of the app means that
    /// the app is too old ([`NEEDS_NEWER_APP`]). In a kit that names none it is a mistake in the kit.
    pub fn in_kit(self, abi: &crate::manifest::AbiSpec) -> Self {
        if !self.unknown_word || abi.needs.is_empty() {
            return self;
        }
        Self::new(
            NEEDS_NEWER_APP,
            format!(
                "the kit needs a newer app, {} or later ({}): {}",
                abi.min_app,
                abi.needs.join(", "),
                self.message
            ),
        )
    }
}

impl fmt::Display for PnkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}
