//! Bounded, streaming readers of the Switch containers a build reads: `.nup`, PFS0 (an NSP's) and RomFS. A reader seeks to what it is asked
//! for and never holds a whole container in memory; a malformed or cyclic one is refused with an [`ArchiveError`].

pub mod bounded;
pub mod error;
pub mod nup;
pub mod pfs0;
pub mod romfs;

pub use bounded::{BoundedReader, copy_stream_bounded};
pub use error::ArchiveError;
pub use nup::{
    NupBuildPackage, NupCodec, NupDirRecord, NupFileRecord, NupNode, NupPackage, NupPackageKind,
    NupReader, NupSubtree, NupSuperblock, build_nup,
};
pub use pfs0::{Pfs0Entry, Pfs0Reader, build_pfs0};
pub use romfs::{
    RomFsDirEntry, RomFsDirListing, RomFsFileEntry, RomFsHeader, RomFsReader, build_romfs,
    calc_path_hash,
};
