// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming, bounded-memory Nintendo Switch archive and compression readers.
// Format parsers and bounds-checking invariants refactored from Peanuts Native's
// Python/C build and import pipeline (davdxpx, igawa6).

pub mod bounded;
pub mod error;
pub mod nup;
pub mod pfs0;
pub mod romfs;
pub mod sarc;
pub mod yaz0;

pub use bounded::{copy_stream_bounded, BoundedReader};
pub use error::ArchiveError;
pub use nup::{
    build_nup, NupBuildPackage, NupCodec, NupDirRecord, NupFileRecord, NupNode, NupPackage,
    NupPackageKind, NupReader, NupSubtree, NupSuperblock,
};
pub use pfs0::{build_pfs0, Pfs0Entry, Pfs0Reader};
pub use romfs::{
    build_romfs, calc_path_hash, RomFsDirEntry, RomFsDirListing, RomFsFileEntry, RomFsHeader,
    RomFsReader,
};
pub use sarc::{build_sarc, sarc_name_hash, SarcEntry, SarcReader};
pub use yaz0::{
    compress_slice as yaz0_compress, decompress_reader as yaz0_decompress_reader,
    decompress_slice as yaz0_decompress, decompress_slice_with_limit as yaz0_decompress_with_limit,
    Yaz0Header, Yaz0Reader,
};
