// SPDX-License-Identifier: GPL-3.0-only
// What engine/host/hle_sdk16.c read of a font file before crates/rt-horizon/src/font_file.rs, for compare_font_file.c: copied as it stood. old_header is font_map's.
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef struct { uint8_t *p; size_t n; } font_t;   // p: BFTTF header + TTF, n: both
static void old_header(uint8_t *m, size_t n) {
    uint32_t done = 0x18029a7fu, len = __builtin_bswap32((uint32_t)n ^ 0x49621806u);
    memcpy(m, &done, 4); memcpy(m + 4, &len, 4);
}
// A TrueType font with variations (an 'fvar' table): its glyf outlines are the default instance, which a renderer without variation support may still not draw
static int font_variable(const font_t *f) {
    const uint8_t *t = f->p + 8; size_t n = f->n - 8;
    if (n < 12) return 0;
    unsigned k = (unsigned)t[4] << 8 | t[5];
    for (unsigned i = 0; i < k && 12 + 16 * (size_t)i + 4 <= n; i++) if (!memcmp(t + 12 + 16 * i, "fvar", 4)) return 1;
    return 0;
}
// Whether the file is a plain single TrueType font the SDK's font engine can be handed: an sfnt header (0x00010000 or 'true'), not a collection ('ttcf': the phones' CJK fonts, which the engine is not known
//   to take) and not CFF outlines ('OTTO': Noto Sans CJK .otf), a table directory that lies inside the file, and the tables a TrueType renderer needs (head, cmap, glyf, loca, maxp). Returns NULL, or why not.
//   A TTC is not unpacked: Android's CJK collection holds CFF faces, which this would reject anyway, and no TrueType-flavoured CJK face has been seen on a phone to test one with.
static const char *font_unusable(const font_t *f) {
    const uint8_t *t = f->p + 8; size_t n = f->n - 8;
    if (n < 12) return "shorter than an sfnt header";
    if (!memcmp(t, "ttcf", 4)) return "a font collection (.ttc)";
    if (!memcmp(t, "OTTO", 4)) return "CFF outlines (OpenType, not TrueType)";
    if (memcmp(t, "\0\1\0\0", 4) && memcmp(t, "true", 4)) return "not an sfnt font";
    unsigned k = (unsigned)t[4] << 8 | t[5], seen = 0;
    if (k == 0 || 12 + 16 * (size_t)k > n) return "table directory outside the file";
    static const char *need[] = {"head", "cmap", "glyf", "loca", "maxp"};
    for (unsigned i = 0; i < k; i++) {
        const uint8_t *r = t + 12 + 16 * (size_t)i;
        uint64_t off = (uint64_t)r[8] << 24 | r[9] << 16 | r[10] << 8 | r[11], len = (uint64_t)r[12] << 24 | r[13] << 16 | r[14] << 8 | r[15];
        if (off + len > n) return "a table lies outside the file";
        for (unsigned j = 0; j < 5; j++) if (!memcmp(r, need[j], 4)) seen |= 1u << j;
    }
    return seen == 31 ? NULL : "no TrueType outlines (head, cmap, glyf, loca, maxp)";
}
