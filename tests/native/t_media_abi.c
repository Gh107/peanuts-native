// SPDX-License-Identifier: GPL-3.0-only
// The layouts and numbers crates/rt-horizon writes down of dav1d and libvpx (src/av1_decoder/dav1d.rs, src/vpx.rs), against the headers in third_party. Compiled by
// tests/test_media_abi.py; nothing in it runs.
#include <errno.h>
#include <stddef.h>
#include "dav1d/dav1d.h"
#include "vpx/vp8dx.h"
#include "vpx/vpx_decoder.h"
#define AT(type, field, at) _Static_assert(offsetof(type, field) == (at), #type " " #field)
#define IS(what, value) _Static_assert((what) == (value), #what)

IS(sizeof(Dav1dSettings), 96);
AT(Dav1dSettings, n_threads, 0);
AT(Dav1dSettings, max_frame_delay, 4);
AT(Dav1dSettings, allocator, 24);
AT(Dav1dSettings, logger.cookie, 48);
AT(Dav1dSettings, logger.callback, 56);
IS(sizeof(Dav1dData), 72);
AT(Dav1dData, data, 0);
AT(Dav1dData, sz, 8);
AT(Dav1dData, m.timestamp, 24);
IS(sizeof(Dav1dPicture), 272);
AT(Dav1dPicture, seq_hdr, 0);
AT(Dav1dPicture, data, 16);
AT(Dav1dPicture, stride, 40);
AT(Dav1dPicture, p.w, 56);
AT(Dav1dPicture, p.h, 60);
AT(Dav1dPicture, p.layout, 64);
AT(Dav1dPicture, p.bpc, 68);
AT(Dav1dPicture, m.timestamp, 72);
AT(Dav1dSequenceHeader, mtrx, 24);
AT(Dav1dSequenceHeader, color_range, 33);
IS(sizeof(((Dav1dSequenceHeader *)0)->mtrx), 4);
IS(sizeof(((Dav1dSequenceHeader *)0)->color_range), 1);
IS(DAV1D_PIXEL_LAYOUT_I420, 1);
IS(DAV1D_ERR(EAGAIN), -EAGAIN);

IS(VPX_DECODER_ABI_VERSION, 12);
IS(sizeof(vpx_codec_ctx_t), 56);
IS(sizeof(vpx_codec_dec_cfg_t), 12);
AT(vpx_codec_dec_cfg_t, w, 4);
AT(vpx_codec_dec_cfg_t, h, 8);
AT(vpx_image_t, cs, 4);
AT(vpx_image_t, range, 8);
AT(vpx_image_t, d_w, 24);
AT(vpx_image_t, d_h, 28);
AT(vpx_image_t, planes, 48);
AT(vpx_image_t, stride, 80);
IS(VPX_CODEC_OK, 0);
IS(VPX_CS_UNKNOWN, 0);
IS(VPX_CS_BT_709, 2);
IS(VPX_CS_BT_2020, 5);
IS(VPX_CR_FULL_RANGE, 1);
