// NVN texture storage: the C names of crates/rt-texture/src/layout.rs and linear.rs, which have the rules and their reasons
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "../../include/pn_texture.h"

typedef PnNvnTexDesc nvn_texdesc;
typedef PnNvnTexLayout nvn_texlayout;

#define nvn_tex_layout pn_tex_layout
#define nvn_tex_level_offset pn_tex_level_offset
#define nvn_tex_level_of pn_tex_level_of
#define nvn_tex_parent_off pn_tex_parent_offset
#define nvn_tex_level_gobs pn_tex_level_gobs
#define nvn_tex_level_tiles pn_tex_level_block
#define nvn_tex_sparse_tiles pn_tex_sparse_tiles
#define nvn_tex_linear_stride pn_tex_linear_stride
#define nvn_fmt_bpb pn_tex_block
// The text a texture's ask for placed memory carries (vka_mem.c gpb_pool_need's why, counted by reason on its "N placements" line): `what`, or `bc` for a block-compressed format
static inline const char *nvn_fmt_why(int format, const char *what, const char *bc) { int bw = 1; nvn_fmt_bpb(format, &bw, NULL); return bw > 1 ? bc : what; }
