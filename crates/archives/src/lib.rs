// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming, bounded-memory Nintendo Switch archive and compression readers.
// Format parsers and bounds-checking invariants refactored from Peanuts Native's
// Python/C build and import pipeline (davdxpx, igawa6).

pub mod aes256;
mod aes_raw;
pub mod arh;
pub mod bdt;
pub mod bea;
pub mod bounded;
pub mod cityhash;
pub mod cpk;
pub mod error;
pub mod import;
pub mod kpka;
pub mod ktgl;
pub mod lz4_block;
pub mod lz4_frame;
pub mod lzma_raw;
pub mod mtarc;
pub mod nso;
pub mod nup;
pub mod nx;
pub mod pfs0;
pub mod phyre_kit;
pub mod romfs;
pub mod sarc;
pub mod scanner;
pub mod sha256_raw;
pub mod trinity;
pub mod ue3;
pub mod uepak;
pub mod unityfs;
pub mod yaz0;
pub mod zstd_dec;

pub use aes256::{Aes256Key, aes256_ecb_decrypt, aes256_ecb_encrypt_padded};
pub use arh::{
    ARH1_MAGIC, ARH2_MAGIC, ArhEntry, CMP_ZLIB_MAGIC, DEFAULT_MAX_ARH_ENTRIES, XBC1_MAGIC,
    build_arh1, build_arh2, build_cmp_zlib, build_xbc1, decode_monolith_cmp_zlib, decode_xbc1,
    is_arh_head, parse_arh_entries, parse_arh_entries_with_limit,
};
pub use bdt::{
    BDF3_MAGIC, BHD5_MAGIC, BND3_MAGIC, BdtReader, Bhd5Entry, Bnd3Entry, DCX_MAGIC,
    DEFAULT_MAX_BHD5_ENTRIES, DEFAULT_MAX_BND3_ENTRIES, build_bhd5, build_bnd3, build_dcx_dflt,
    decode_dcx, parse_bhd5, parse_bhd5_reader, parse_bhd5_with_limit, parse_bnd3_entries,
};
pub use bea::{
    ASST_MAGIC, BEA_MAGIC, BeaEntry, BeaReader, DEFAULT_MAX_BEA_ENTRIES, build_bea,
};
pub use bounded::{BoundedReader, copy_stream_bounded};
pub use kpka::{
    DEFAULT_MAX_KPKA_BLOCKS, DEFAULT_MAX_KPKA_ENTRIES, KPKA_BLOCKS, KPKA_IN_BLOCKS, KPKA_MAGIC,
    KpkaBlockTable, KpkaEntry, KpkaOodleDecoder, KpkaReader, build_kpka, build_kpka_blocked,
};
pub use mtarc::{
    DEFAULT_MAX_MTARC_ENTRIES, MTARC_MAGIC, MTSPK_MAGIC, MtArcEntry, MtArcReader, build_mtarc_v7,
    build_mtarc_v9,
};
pub use trinity::{
    DEFAULT_MAX_TRINITY_FILES, DEFAULT_MAX_TRINITY_PACKS, ONEPACK_MAGIC, TRINITY_COMP_OODLE,
    TrinityDescriptor, TrinityFileEntry, TrinityFsReader, TrinityPackInfo, build_synthetic_trinity,
    parse_trpfd,
};
pub use cityhash::city64;
pub use cpk::{
    CPK_MAGIC, CRILAYLA_MAGIC, CpkBuildEntry, CpkEntry, CpkReader, DEFAULT_MAX_CPK_ENTRIES,
    DEFAULT_MAX_UTF_TABLE_BYTES, TOC_MAGIC, UTF_MAGIC, UtfTable, UtfValue, build_cpk,
    crilayla_compress, crilayla_decompress, parse_utf, unmask_utf, utf_table_bytes,
};
pub use error::ArchiveError;
pub use ktgl::{
    DOK_MAGIC, G2S_MAGIC, IDRK_CHUNK_MAX_BYTES, IDRK_MAGIC, IdrkEntry, KTGL_ZL_CHUNK_MAX_BYTES,
    LnkEntry, PDRK_MAGIC, SPKG_MAGIC, build_idrk_entry, build_kt_gz, build_kt_zl,
    decompress_kt_gz, decompress_kt_lnk, decompress_kt_zl, idrk_decode_to_vec,
    idrk_decode_to_writer, idrk_read_head, kt_gz_expanded_size, parse_lnk_entries_reader,
    scan_idrk_entries_reader,
};
pub use lz4_block::{
    compress_lz4_block, decompress_lz4_block, decompress_lz4_block_into, decompress_lz4_block_max,
};
pub use scanner::{ArchiveCursor, ReadAtExt, checked_sub_range, read_bounded_vec};
pub use ue3::{
    BMSG_MAGIC, DNBC_MAGIC, UE3_TAG, Ue3BlockDecoder, build_ue3_chunk, decode_ue3_body,
    decode_ue3_body_reader, decode_ue3_body_with_decoder, is_ue3_package_head,
    is_ue3_whole_compressed,
};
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
pub use phyre_kit::{KIT_MAGIC, KitEntry, build_kit, parse_kit_index, read_kit_entry};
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
    ZSTD_MAGIC, compress as zstd_compress,
    decompress_prefix_with_limit as zstd_decompress_prefix,
    decompress_slice_with_limit as zstd_decompress_with_limit,
    normalize_compression_level as normalize_zstd_level,
};
