// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming, bounded-memory Nintendo Switch archive and compression readers.
// Format parsers and bounds-checking invariants refactored from Peanuts Native's
// Python/C build and import pipeline (davdxpx, igawa6).

pub mod aes256;
mod aes_raw;
pub mod bounded;
pub mod cityhash;
pub mod error;
pub mod import;
pub mod lz4_block;
pub mod lz4_frame;
pub mod lzma_raw;
pub mod nso;
pub mod nup;
pub mod nx;
pub mod pfs0;
pub mod romfs;
pub mod sarc;
pub mod sha256_raw;
pub mod uepak;
pub mod unityfs;
pub mod yaz0;
pub mod zstd_dec;

pub use aes256::{Aes256Key, aes256_ecb_decrypt, aes256_ecb_encrypt_padded};
pub use bounded::{BoundedReader, copy_stream_bounded};
pub use cityhash::city64;
pub use error::ArchiveError;
pub use lz4_block::{compress_lz4_block, decompress_lz4_block, decompress_lz4_block_into};
pub use lzma_raw::{
    DEFAULT_MAX_DICT_SIZE, DEFAULT_MAX_OUTPUT_SIZE, LzmaDecoder, LzmaProps, LzmaRawReader,
    decompress_raw_with_props, decompress_unity_lzma, encode_lzma1_uncompressed_literals,
};
pub use nso::{NSO_MAGIC, decompress_nso_image};
pub use nup::{
    NupBuildPackage, NupCodec, NupDirRecord, NupFileRecord, NupNode, NupPackage, NupPackageKind,
    NupReader, NupSubtree, NupSuperblock, build_nup,
};
pub use pfs0::{Pfs0Entry, Pfs0Reader, build_pfs0};
pub use romfs::{
    RomFsDirEntry, RomFsDirListing, RomFsFileEntry, RomFsHeader, RomFsReader, build_romfs,
    calc_path_hash,
};
pub use sarc::{SarcEntry, SarcReader, build_sarc, sarc_name_hash};
pub use uepak::{
    DEFAULT_MAX_PAK_BLOCK_SIZE, DEFAULT_MAX_PAK_ENTRIES, DEFAULT_MAX_PAK_ENTRY_BYTES,
    DEFAULT_MAX_PAK_INDEX_BYTES, ShaderArchiveV2BuildMap, ShaderArchiveV2BuildShader,
    ShaderArchiveV2Payload, ShaderCodeArchiveV2Reader, ShaderEntryV2, ShaderMapEntryV2,
    UE_PAK_DELETED_LOCATION, UE_PAK_MAGIC, UePakBlock, UePakBuildCompression, UePakBuildEntry,
    UePakCompressionMethod, UePakEntry, UePakEntryReader, UePakFooter, UePakReader,
    build_shader_code_archive_v2, build_uepak_v4, build_uepak_v8, build_uepak_v11,
    extract_arm64_split_aes_keys, find_aes_key_windows, parse_pak_footer,
    probe_mount_point_aes_block,
};
pub use unityfs::{
    CLASS_COMPUTE_SHADER, CLASS_SHADER, CLASS_TEXT_ASSET, CommonStringTable,
    FLAG_BLOCK_INFO_NEED_PADDING_AT_START, FLAG_BLOCKS_INFO_AT_END, ParsedSubprogram,
    SerializedFile, SerializedFileHeader, SerializedObjectMeta, SerializedType, ShaderAsset,
    ShaderPassStage, ShaderPlatformLayout, ShaderSubprogram, SynthSerializedObject,
    SynthSerializedType, TextAsset, TypeTreeCache, TypeTreeNode, TypeValue, UNITYFS_MAGIC,
    UnityFsBlock, UnityFsBuildOptions, UnityFsCompression, UnityFsHeader, UnityFsLimits,
    UnityFsNode, UnityFsNodeReader, UnityFsReader, build_serialized_file,
    build_synthetic_shader_v17, build_synthetic_shader_v22, build_synthetic_subprogram,
    build_synthetic_text_asset, build_unityfs_bundle, is_serialized, is_serialized_head,
    known_tree, parse_subprogram, tree_from_layout,
};
pub use yaz0::{
    Yaz0Header, Yaz0Reader, compress_slice as yaz0_compress,
    decompress_reader as yaz0_decompress_reader, decompress_slice as yaz0_decompress,
    decompress_slice_with_limit as yaz0_decompress_with_limit,
};
pub use zstd_dec::{
    ZSTD_MAGIC, decompress_slice_with_limit as zstd_decompress_with_limit,
};
