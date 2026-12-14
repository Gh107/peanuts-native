// Peanuts Native — .pnk Anchors Manifest Parser & Validator
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

use std::collections::HashSet;

use serde::Deserialize;
use thiserror::Error;

/// Canonical format header for `.pnk` `profile/anchors.toml`.
pub const PN_ANCHOR_FORMAT: &str = "pnk-anchors/1";

/// Maximum length of an anchor or extension identifier.
pub const MAX_ANCHOR_NAME_LEN: usize = 64;

/// Maximum length of a target Switch module name (e.g. `"main"`, `"subsdk0"`).
pub const MAX_ANCHOR_MODULE_LEN: usize = 32;

/// Maximum byte size covered by a single anchor binding.
pub const MAX_ANCHOR_SIZE_BYTES: u32 = 4096;

/// Maximum offset within a module (`1 GiB` bound).
pub const MAX_ANCHOR_OFFSET: u64 = 0x4000_0000;

/// Maximum pointer-chain depth supported by an anchor.
pub const MAX_POINTER_CHAIN_LEN: usize = 8;

/// Kind of binding declared by an [`AnchorEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorKind {
    /// ARM64 instruction/hook site inside module `.text`.
    Code,
    /// Direct typed data field at a module offset.
    Data,
    /// Multi-level pointer dereference chain rooted at `offset`.
    PointerChain,
}

impl AnchorKind {
    fn parse(raw: &str) -> Result<Self, AnchorParseError> {
        match raw.trim() {
            "code" => Ok(Self::Code),
            "data" => Ok(Self::Data),
            "pointer_chain" | "chain" => Ok(Self::PointerChain),
            other => Err(AnchorParseError::InvalidKind(other.to_string())),
        }
    }
}

/// Declared modular runtime extension inside `anchors.toml` (e.g. `"companion"` or `"mk8_cups"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDecl {
    pub name: String,
    pub enabled: bool,
    pub kind: String,
}

/// Single validated anchor binding inside `anchors.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnchorEntry {
    pub name: String,
    pub extension: String,
    pub module: String,
    pub kind: AnchorKind,
    pub offset: u64,
    pub chain: Vec<u64>,
    pub size: u32,
    pub writable: bool,
    pub build_id: Option<String>,
}

/// Validated contents of a `.pnk` `profile/anchors.toml` manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnchorsManifest {
    pub format: String,
    pub title_id: Option<String>,
    pub extensions: Vec<ExtensionDecl>,
    pub anchors: Vec<AnchorEntry>,
}

impl AnchorsManifest {
    /// Returns all anchor entries owned by `extension_name`.
    pub fn anchors_for_extension(&self, extension_name: &str) -> Vec<&AnchorEntry> {
        self.anchors
            .iter()
            .filter(|a| a.extension == extension_name)
            .collect()
    }

    /// Finds an anchor entry by exact name.
    pub fn find_anchor(&self, name: &str) -> Option<&AnchorEntry> {
        self.anchors.iter().find(|a| a.name == name)
    }

    /// Returns `true` if `extension_name` is declared and enabled (or if no extension list is present).
    pub fn is_extension_enabled(&self, extension_name: &str) -> bool {
        self.extensions
            .iter()
            .find(|e| e.name == extension_name)
            .is_some_and(|e| e.enabled)
    }
}

/// Errors produced when parsing or validating `anchors.toml`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AnchorParseError {
    #[error("TOML parse error: {0}")]
    Toml(String),
    #[error("unsupported anchors format {0:?}; expected {PN_ANCHOR_FORMAT:?}")]
    UnsupportedFormat(String),
    #[error("invalid title_id {0:?}: expected 16 hex digits")]
    InvalidTitleId(String),
    #[error("invalid {field} name {value:?}: must be 1..={max_len} ASCII [A-Za-z0-9_.-] chars")]
    InvalidName {
        field: &'static str,
        value: String,
        max_len: usize,
    },
    #[error("duplicate {field} {value:?}")]
    DuplicateName { field: &'static str, value: String },
    #[error("invalid anchor kind {0:?}; expected code, data, or pointer_chain")]
    InvalidKind(String),
    #[error("invalid hex offset {0:?}: expected 0x-prefixed hex <= {MAX_ANCHOR_OFFSET:#x}")]
    InvalidHexOffset(String),
    #[error("anchor {name:?} size {size} out of bounds (1..={MAX_ANCHOR_SIZE_BYTES})")]
    InvalidSize { name: String, size: u32 },
    #[error("code anchor {name:?} has invalid constraint: {detail}")]
    InvalidCodeAnchor { name: String, detail: &'static str },
    #[error("anchor {name:?} pointer chain error: {detail}")]
    InvalidChain { name: String, detail: String },
    #[error("anchor {name:?} build_id {value:?} must be 32 or 64 hex digits")]
    InvalidBuildId { name: String, value: String },
    #[error("anchor {name:?} references undeclared extension {extension:?}")]
    UndeclaredExtension { name: String, extension: String },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnchorsDoc {
    format: String,
    #[serde(default)]
    title_id: Option<String>,
    #[serde(default, alias = "extensions")]
    extension: Vec<RawExtensionDecl>,
    #[serde(default, alias = "anchors")]
    anchor: Vec<RawAnchorEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExtensionDecl {
    name: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_ext_kind")]
    kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnchorEntry {
    name: String,
    #[serde(default = "default_extension")]
    extension: String,
    module: String,
    kind: String,
    offset: String,
    #[serde(default)]
    chain: Vec<String>,
    size: u32,
    #[serde(default)]
    writable: bool,
    #[serde(default)]
    build_id: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_ext_kind() -> String {
    "extension".to_string()
}

fn default_extension() -> String {
    "companion".to_string()
}

fn validate_ident(
    field: &'static str,
    value: &str,
    max_len: usize,
) -> Result<String, AnchorParseError> {
    if value.is_empty()
        || value.len() > max_len
        || value == "."
        || value == ".."
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return Err(AnchorParseError::InvalidName {
            field,
            value: value.to_string(),
            max_len,
        });
    }
    Ok(value.to_string())
}

fn parse_strict_hex_u64(raw: &str) -> Result<u64, AnchorParseError> {
    let hex_digits = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .ok_or_else(|| AnchorParseError::InvalidHexOffset(raw.to_string()))?;
    if hex_digits.is_empty()
        || hex_digits.len() > 16
        || !hex_digits.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(AnchorParseError::InvalidHexOffset(raw.to_string()));
    }
    let val = u64::from_str_radix(hex_digits, 16)
        .map_err(|_| AnchorParseError::InvalidHexOffset(raw.to_string()))?;
    if val > MAX_ANCHOR_OFFSET {
        return Err(AnchorParseError::InvalidHexOffset(raw.to_string()));
    }
    Ok(val)
}

/// Parses and strictly validates a `.pnk` `profile/anchors.toml` document.
pub fn parse_anchors_toml(src: &str) -> Result<AnchorsManifest, AnchorParseError> {
    let raw: RawAnchorsDoc =
        toml::from_str(src).map_err(|e| AnchorParseError::Toml(e.to_string()))?;

    if raw.format != PN_ANCHOR_FORMAT {
        return Err(AnchorParseError::UnsupportedFormat(raw.format));
    }

    let title_id = if let Some(tid) = raw.title_id {
        if tid.len() != 16 || !tid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AnchorParseError::InvalidTitleId(tid));
        }
        Some(tid.to_ascii_uppercase())
    } else {
        None
    };

    let mut seen_exts = HashSet::new();
    let mut extensions = Vec::with_capacity(raw.extension.len());
    for ext in raw.extension {
        let name = validate_ident("extension", &ext.name, MAX_ANCHOR_NAME_LEN)?;
        if !seen_exts.insert(name.clone()) {
            return Err(AnchorParseError::DuplicateName {
                field: "extension",
                value: name,
            });
        }
        let kind = validate_ident("extension.kind", &ext.kind, MAX_ANCHOR_NAME_LEN)?;
        extensions.push(ExtensionDecl {
            name,
            enabled: ext.enabled,
            kind,
        });
    }

    let mut seen_anchors = HashSet::new();
    let mut anchors = Vec::with_capacity(raw.anchor.len());
    for entry in raw.anchor {
        let name = validate_ident("anchor", &entry.name, MAX_ANCHOR_NAME_LEN)?;
        if !seen_anchors.insert(name.clone()) {
            return Err(AnchorParseError::DuplicateName {
                field: "anchor",
                value: name,
            });
        }
        let extension = validate_ident("anchor.extension", &entry.extension, MAX_ANCHOR_NAME_LEN)?;
        if !extensions.is_empty() && !seen_exts.contains(&extension) {
            return Err(AnchorParseError::UndeclaredExtension { name, extension });
        }
        let module = validate_ident("anchor.module", &entry.module, MAX_ANCHOR_MODULE_LEN)?;
        let kind = AnchorKind::parse(&entry.kind)?;
        let offset = parse_strict_hex_u64(&entry.offset)?;

        if entry.size == 0 || entry.size > MAX_ANCHOR_SIZE_BYTES {
            return Err(AnchorParseError::InvalidSize {
                name,
                size: entry.size,
            });
        }

        let mut chain = Vec::with_capacity(entry.chain.len());
        for c in &entry.chain {
            chain.push(parse_strict_hex_u64(c)?);
        }

        match kind {
            AnchorKind::Code => {
                if entry.writable {
                    return Err(AnchorParseError::InvalidCodeAnchor {
                        name,
                        detail: "code anchors cannot be writable",
                    });
                }
                if entry.size < 4 || entry.size % 4 != 0 {
                    return Err(AnchorParseError::InvalidCodeAnchor {
                        name,
                        detail: "code anchor size must be a non-zero multiple of 4 bytes",
                    });
                }
                if !chain.is_empty() {
                    return Err(AnchorParseError::InvalidChain {
                        name,
                        detail: "code anchors cannot specify pointer chain offsets".to_string(),
                    });
                }
            }
            AnchorKind::Data => {
                if !chain.is_empty() {
                    return Err(AnchorParseError::InvalidChain {
                        name,
                        detail: "data anchors cannot specify pointer chain offsets".to_string(),
                    });
                }
            }
            AnchorKind::PointerChain => {
                if chain.is_empty() || chain.len() > MAX_POINTER_CHAIN_LEN {
                    return Err(AnchorParseError::InvalidChain {
                        name,
                        detail: format!(
                            "pointer_chain requires 1..={MAX_POINTER_CHAIN_LEN} offsets, got {}",
                            chain.len()
                        ),
                    });
                }
            }
        }

        let build_id = if let Some(bid) = entry.build_id {
            if (bid.len() != 32 && bid.len() != 64) || !bid.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(AnchorParseError::InvalidBuildId { name, value: bid });
            }
            Some(bid.to_ascii_lowercase())
        } else {
            None
        };

        anchors.push(AnchorEntry {
            name,
            extension,
            module,
            kind,
            offset,
            chain,
            size: entry.size,
            writable: entry.writable,
            build_id,
        });
    }

    Ok(AnchorsManifest {
        format: raw.format,
        title_id,
        extensions,
        anchors,
    })
}
