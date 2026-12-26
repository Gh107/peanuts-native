// How a picture lies in a MediaCodec output buffer as it was read in engine/host/android/av_android.h, for compare_movie_picture.c
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <string.h>
// ---------- MediaCodec output layouts ----------
// A ByteBuffer output picture: planar I420 (COLOR_FormatYUV420Planar 19 and PackedPlanar 20), semi-planar NV12 (21, PackedSemiPlanar 39, Flexible 0x7f420888 when 21 was asked for,
// Qualcomm's 32m 0x7fa30c04) or NV21 (Qualcomm 0x7fa30c00). stride / slice are the format's "stride" / "slice-height"; the crop rectangle is inclusive of its left / top edge
enum { NXYUV_NONE, NXYUV_I420, NXYUV_NV12, NXYUV_NV21 };
static inline int nx_yuv_kind(int color_format) {
    switch (color_format) {
    case 19: case 20: return NXYUV_I420;
    case 21: case 39: case 0x7f420888: case 0x7fa30c04: return NXYUV_NV12;
    case 0x7fa30c00: return NXYUV_NV21;
    default: return NXYUV_NONE;
    }
}
typedef struct { int kind, stride, slice, cl, ct, cw, ch; } nx_yuv_layout;
// Bytes a picture of this layout must have: the luma at its slice height, then the chroma rows the crop reads (nx_yuv_to_nv12), not the slice height's. Qualcomm's AV1 decoder
// (c2.qti.av1.decoder) gives the first picture of a stream with its luma padded to a slice height of 1088 and 540 chroma rows after it (3,125,760 bytes for 1920x1080):
// counted at 544 chroma rows the buffer looked short, the copy fell back to a slice height of 1080 and read its chroma from the luma's zero padding, which showed as green
// stripes at the top of the first picture of every movie (Ocarina of Time, Galaxy S25)
static inline size_t nx_yuv_bytes(const nx_yuv_layout *L) {
    size_t y = (size_t)L->stride * L->slice, plane = (size_t)(L->slice + 1) / 2, rows = (size_t)(L->ct / 2) + (size_t)((L->ch + 1) / 2);
    if (rows > plane) rows = plane;
    return L->kind == NXYUV_I420 ? y + (plane + rows) * (size_t)((L->stride + 1) / 2) : y + rows * (size_t)L->stride;   // I420: all of U, then the V rows read
}
// The cropped picture as tight NV12 of an even size (W = cw rounded up to even, H likewise): Y stride W, then UV at W * H, stride W.
// Returns 0, or -1 when the buffer is smaller than the layout says
static inline int nx_yuv_to_nv12(const uint8_t *src, size_t n, const nx_yuv_layout *L, uint8_t *dst) {
    if (L->kind == NXYUV_NONE || L->stride < L->cl + L->cw || L->slice < L->ct + L->ch || n < nx_yuv_bytes(L)) return -1;
    int W = (L->cw + 1) & ~1, H = (L->ch + 1) & ~1;
    for (int r = 0; r < H; r++) {
        int sr = L->ct + (r < L->ch ? r : L->ch - 1);
        memcpy(dst + (size_t)r * W, src + (size_t)sr * L->stride + L->cl, (size_t)L->cw);
        if (W > L->cw) dst[(size_t)r * W + W - 1] = dst[(size_t)r * W + L->cw - 1];
    }
    uint8_t *uv = dst + (size_t)W * H; size_t yb = (size_t)L->stride * L->slice;
    int c0 = L->cl / 2, r0 = L->ct / 2, cols = W / 2, rows = H / 2, maxr = (L->slice + 1) / 2 - 1;
    for (int r = 0; r < rows; r++) {
        int sr = r0 + r; if (sr > maxr) sr = maxr;
        uint8_t *o = uv + (size_t)r * W;
        if (L->kind == NXYUV_I420) {
            int cs = (L->stride + 1) / 2; const uint8_t *u = src + yb + (size_t)sr * cs + c0, *v = src + yb + (size_t)((L->slice + 1) / 2) * cs + (size_t)sr * cs + c0;
            for (int c = 0; c < cols; c++) { o[2 * c] = u[c]; o[2 * c + 1] = v[c]; }
        } else {
            const uint8_t *s = src + yb + (size_t)sr * L->stride + 2 * c0;
            if (L->kind == NXYUV_NV12) memcpy(o, s, (size_t)cols * 2);
            else for (int c = 0; c < cols; c++) { o[2 * c] = s[2 * c + 1]; o[2 * c + 1] = s[2 * c]; }
        }
    }
    return 0;
}
