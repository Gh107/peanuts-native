// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unified ReadAt + BoundedReader streaming container scanner trait and registry.

use std::io::{Read, Seek};

use archives::nx::read_at::ReadAt;
use archives::scanner::ArchiveCursor;

use crate::dedup::ShaderCollector;
use crate::error::SplitError;
use crate::extract::{arh, bdt, bea, cpk, kpka, ktgl, mtarc, trinity, ue3};

/// Combined `Read + Seek` marker trait enabling object-safe scanner dispatch.
pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek + ?Sized> ReadSeek for T {}

/// Per-container scan metadata and safety budgets.
#[derive(Debug, Clone, Copy)]
pub struct ScanContext<'a> {
    /// Archive-relative POSIX path (no leading slash).
    pub rel: &'a str,
    /// Source label emitted in `shader_map.tsv` rows.
    pub label: &'a str,
    /// Total length of the container slice in bytes.
    pub total_size: u64,
    /// Maximum memory allowed for any decoded blob or table.
    pub max_blob_bytes: usize,
    /// Current archive nesting depth (enforced against `NEST_DEPTH_LIMIT`).
    pub depth: usize,
}

/// Pluggable streaming container scanner for Tier-1/2/3 shader container formats.
///
/// New format readers implement this trait and register into [`ScannerRegistry`].
pub trait ContainerScanner: Send + Sync {
    /// Short stable scanner identifier (e.g. `"cpk"`, `"ue3"`, `"kt_spkg"`, `"kt_idrk"`).
    fn name(&self) -> &'static str;

    /// Returns `true` when this scanner handles the container identified by `(rel, head, total_size)`.
    fn matches_head(&self, rel: &str, head: &[u8], total_size: u64) -> bool;

    /// Scans `[base, base + ctx.total_size)` from a positionless [`ReadAt`] source.
    fn scan_range(
        &self,
        source: &dyn ReadAt,
        base: u64,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError> {
        let mut cur = ArchiveCursor::new(source, base, ctx.total_size)?;
        self.scan_reader(&mut cur, ctx, out)
    }

    /// Scans a bounded seekable stream covering `[0, ctx.total_size)`.
    fn scan_reader(
        &self,
        reader: &mut dyn ReadSeek,
        ctx: &ScanContext<'_>,
        out: &mut ShaderCollector,
    ) -> Result<(), SplitError>;
}

/// Ordered registry of [`ContainerScanner`] implementations.
#[derive(Default)]
pub struct ScannerRegistry {
    scanners: Vec<Box<dyn ContainerScanner>>,
}

impl ScannerRegistry {
    /// Creates an empty scanner registry.
    pub fn new() -> Self {
        Self {
            scanners: Vec::new(),
        }
    }

    /// Creates a registry populated with the Tier-1 streaming container scanners
    /// (CRI CPK, Unreal Engine 3, Koei Tecmo SPKG/kt_gz, Koei Tecmo `.ZL_`, Koei Tecmo IDRK/PDRK,
    /// Monolith XBC1/HCPS loose entries, FromSoftware BDF3, Capcom KPKA,
    /// Capcom MT Framework ARC, Bezel Engine BEA/SCNE, and Game Freak Trinity ONEPACK).
    pub fn default_tier1() -> Self {
        let mut reg = Self::new();
        reg.register(cpk::CpkScanner);
        reg.register(ktgl::KtIdrkScanner);
        reg.register(ktgl::KtZlScanner);
        reg.register(ktgl::KtSpkgScanner);
        reg.register(ue3::Ue3Scanner);
        reg.register(arh::MonolithXbcScanner);
        reg.register(bdt::BdtScanner);
        reg.register(kpka::KpkaScanner);
        reg.register(mtarc::MtArcScanner);
        reg.register(bea::BeaScanner);
        reg.register(trinity::TrinityScanner);
        reg
    }

    /// Appends a scanner to the registry.
    pub fn register(&mut self, scanner: impl ContainerScanner + 'static) {
        self.scanners.push(Box::new(scanner));
    }

    /// Returns the first registered scanner matching `(rel, head, total_size)`.
    pub fn find(&self, rel: &str, head: &[u8], total_size: u64) -> Option<&dyn ContainerScanner> {
        self.scanners
            .iter()
            .find(|s| s.matches_head(rel, head, total_size))
            .map(Box::as_ref)
    }

    /// Returns all registered scanners in dispatch order.
    pub fn scanners(&self) -> &[Box<dyn ContainerScanner>] {
        &self.scanners
    }
}
