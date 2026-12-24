// SPDX-License-Identifier: GPL-3.0-only
// The Mii rules of engine/host/hle_mii.c as they were before crates/rt-horizon/src/mii.rs, for compare_mii.c: copied as they stood, only the random bits and the player's
// Miis are the test's.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

static uint64_t old_entropy[2]; static int old_entropy_at;
static uint64_t dm_entropy64(void) { return old_entropy[old_entropy_at++ & 1]; }

typedef struct __attribute__((packed)) {
    uint8_t create_id[16]; uint16_t nickname[11];
    uint8_t font_region, favorite_color, gender, height, build, type, region_move;
    uint8_t faceline_type, faceline_color, faceline_wrinkle, faceline_make;
    uint8_t hair_type, hair_color, hair_flip;
    uint8_t eye_type, eye_color, eye_scale, eye_aspect, eye_rotate, eye_x, eye_y;
    uint8_t eyebrow_type, eyebrow_color, eyebrow_scale, eyebrow_aspect, eyebrow_rotate, eyebrow_x, eyebrow_y;
    uint8_t nose_type, nose_scale, nose_y;
    uint8_t mouth_type, mouth_color, mouth_scale, mouth_aspect, mouth_y;
    uint8_t beard_color, beard_type, mustache_type, mustache_scale, mustache_y;
    uint8_t glass_type, glass_color, glass_scale, glass_y;
    uint8_t mole_type, mole_scale, mole_x, mole_y, reserved;
} mii_charinfo;
static const struct mii_def { uint8_t faceline_type, faceline_color, faceline_wrinkle, faceline_make, hair_type, hair_color, hair_flip, eye_type, eye_color, eye_scale, eye_aspect, eye_rotate, eye_x, eye_y,
    eyebrow_type, eyebrow_color, eyebrow_scale, eyebrow_aspect, eyebrow_rotate, eyebrow_x, eyebrow_y, nose_type, nose_scale, nose_y, mouth_type, mouth_color, mouth_scale, mouth_aspect, mouth_y,
    mustache_type, beard_type, beard_color, mustache_scale, mustache_y, glass_type, glass_color, glass_scale, glass_y, mole_type, mole_scale, mole_x, mole_y, height, build, gender, favorite_color,
    region_move, font_region, type; } mii_defs[6] = {
    {0, 4, 0, 0, 68, 8, 0, 2, 8, 4, 3, 4, 2, 12, 6, 8, 4, 3, 6, 2, 10, 1, 4, 9, 23, 19, 4, 3, 13, 0, 0, 8, 4, 10, 0, 8, 4, 10, 0, 4, 2, 20, 64, 64, 0, 4, 0, 0, 0},
    {0, 0, 0, 0, 55, 6, 0, 2, 12, 4, 3, 4, 2, 12, 6, 6, 4, 3, 6, 2, 10, 1, 4, 9, 23, 19, 4, 3, 13, 0, 0, 8, 4, 10, 0, 8, 4, 10, 0, 4, 2, 20, 64, 64, 0, 5, 0, 0, 0},
    {0, 1, 0, 0, 33, 1, 0, 2, 8, 4, 3, 4, 2, 12, 6, 1, 4, 3, 6, 2, 10, 1, 4, 9, 23, 19, 4, 3, 13, 0, 0, 8, 4, 10, 0, 8, 4, 10, 0, 4, 2, 20, 64, 64, 0, 0, 0, 0, 0},
    {0, 2, 0, 0, 24, 8, 0, 4, 8, 4, 3, 3, 2, 12, 0, 8, 4, 3, 6, 2, 10, 1, 4, 9, 23, 19, 4, 3, 13, 0, 0, 8, 4, 10, 0, 8, 4, 10, 0, 4, 2, 20, 64, 64, 1, 2, 0, 0, 0},
    {0, 0, 0, 0, 14, 7, 0, 4, 13, 4, 3, 3, 2, 12, 0, 7, 4, 3, 6, 2, 10, 1, 4, 9, 23, 19, 4, 3, 13, 0, 0, 8, 4, 10, 0, 8, 4, 10, 0, 4, 2, 20, 64, 64, 1, 6, 0, 0, 0},
    {0, 0, 0, 0, 12, 1, 0, 4, 8, 4, 3, 3, 2, 12, 0, 1, 4, 3, 6, 2, 10, 1, 4, 9, 23, 19, 4, 3, 13, 0, 0, 8, 4, 10, 0, 8, 4, 10, 0, 4, 2, 20, 64, 64, 1, 7, 0, 0, 0},
};

static void mii_default(mii_charinfo *c, int gender, int index) {
    memset(c, 0, sizeof *c);
    uint64_t a = index >= 0 ? 0x4d49494e44454641ull + (uint64_t)index : dm_entropy64(), b = index >= 0 ? 0x554c54444d484f53ull : dm_entropy64();
    memcpy(c->create_id, &a, 8); memcpy(c->create_id + 8, &b, 8);
    c->create_id[6] = (uint8_t)((c->create_id[6] & 0x0f) | 0x40); c->create_id[8] = (uint8_t)((c->create_id[8] & 0x3f) | 0x80);
    // the favourite colour comes from mii_defs below (the index-based colour that was set here was always overwritten)
    static const char name[] = "no name";
    for (size_t i = 0; i < sizeof name - 1; i++) c->nickname[i] = (uint16_t)name[i];
    if (index >= 0 && index < 6) {   // a default Mii from the console's table (mii_defs)
        const struct mii_def *d = &mii_defs[index];
        c->faceline_type = d->faceline_type; c->faceline_color = d->faceline_color; c->faceline_wrinkle = d->faceline_wrinkle; c->faceline_make = d->faceline_make;
        c->hair_type = d->hair_type; c->hair_color = d->hair_color; c->hair_flip = d->hair_flip;
        c->eye_type = d->eye_type; c->eye_color = d->eye_color; c->eye_scale = d->eye_scale; c->eye_aspect = d->eye_aspect; c->eye_rotate = d->eye_rotate; c->eye_x = d->eye_x; c->eye_y = d->eye_y;
        c->eyebrow_type = d->eyebrow_type; c->eyebrow_color = d->eyebrow_color; c->eyebrow_scale = d->eyebrow_scale; c->eyebrow_aspect = d->eyebrow_aspect; c->eyebrow_rotate = d->eyebrow_rotate;
        c->eyebrow_x = d->eyebrow_x; c->eyebrow_y = d->eyebrow_y;
        c->nose_type = d->nose_type; c->nose_scale = d->nose_scale; c->nose_y = d->nose_y;
        c->mouth_type = d->mouth_type; c->mouth_color = d->mouth_color; c->mouth_scale = d->mouth_scale; c->mouth_aspect = d->mouth_aspect; c->mouth_y = d->mouth_y;
        c->mustache_type = d->mustache_type; c->beard_type = d->beard_type; c->beard_color = d->beard_color; c->mustache_scale = d->mustache_scale; c->mustache_y = d->mustache_y;
        c->glass_type = d->glass_type; c->glass_color = d->glass_color; c->glass_scale = d->glass_scale; c->glass_y = d->glass_y;
        c->mole_type = d->mole_type; c->mole_scale = d->mole_scale; c->mole_x = d->mole_x; c->mole_y = d->mole_y;
        c->height = d->height; c->build = d->build; c->gender = d->gender; c->favorite_color = d->favorite_color;
        c->region_move = d->region_move; c->font_region = d->font_region; c->type = d->type;
        return;
    }
    c->gender = gender == 1; c->height = 64; c->build = 64;
    c->hair_type = 33; c->hair_color = 1;
    c->eye_type = 2; c->eye_color = 8; c->eye_scale = 4; c->eye_aspect = 3; c->eye_rotate = 4; c->eye_x = 2; c->eye_y = 12;
    c->eyebrow_type = 6; c->eyebrow_color = 1; c->eyebrow_scale = 4; c->eyebrow_aspect = 3; c->eyebrow_rotate = 6; c->eyebrow_x = 2; c->eyebrow_y = 10;
    c->nose_type = 1; c->nose_scale = 4; c->nose_y = 9;
    c->mouth_type = 23; c->mouth_color = 19; c->mouth_scale = 4; c->mouth_aspect = 3; c->mouth_y = 13;
    c->beard_color = 8; c->mustache_scale = 4; c->mustache_y = 10;
    c->glass_color = 8; c->glass_scale = 4; c->glass_y = 10;
    c->mole_scale = 4; c->mole_x = 2; c->mole_y = 20;
}

enum { MII_DB_MAX = 100 };
static mii_charinfo g_mii_db[MII_DB_MAX]; static int g_mii_db_n;
static int mii_ok(const mii_charinfo *c) {
    static const struct { uint8_t off, max; } r[] = {
        {38, 3}, {39, 11}, {40, 1}, {41, 127}, {42, 127}, {43, 1}, {44, 3}, {45, 11}, {46, 9}, {47, 11}, {48, 11}, {49, 131}, {50, 99}, {51, 1},
        {52, 59}, {53, 99}, {54, 7}, {55, 6}, {56, 7}, {57, 12}, {58, 18}, {59, 23}, {60, 99}, {61, 8}, {62, 6}, {63, 11}, {64, 12},
        {66, 17}, {67, 8}, {68, 18}, {69, 35}, {70, 99}, {71, 8}, {72, 6}, {73, 18}, {74, 99}, {75, 5}, {76, 5}, {77, 8}, {78, 16},
        {79, 19}, {80, 99}, {81, 7}, {82, 20}, {83, 1}, {84, 8}, {85, 16}, {86, 30}};
    const uint8_t *b = (const uint8_t *)c;
    for (size_t i = 0; i < sizeof r / sizeof r[0]; i++) if (b[r[i].off] > r[i].max) return 0;
    if (c->eyebrow_y < 3 || c->eyebrow_y - 3 > 15 || !c->nickname[0]) return 0;
    return 1;
}
static int mii_db(void) { return g_mii_db_n; }
static int mii_db_find(const void *info) {
    for (int i = 0; info && i < mii_db(); i++) if (!memcmp(g_mii_db[i].create_id, info, 16)) return i;
    return -1;
}

enum { MII_SRC_DATABASE = 1, MII_SRC_DEFAULT = 2, MII_DEFAULTS = 6 };
static int mii_get(void *buf, int n, int src, size_t stride) {
    int k = 0;
    for (int i = 0; (src & MII_SRC_DATABASE) && buf && k < n && i < mii_db(); i++, k++) {   // the player's own Miis first (source 0 = database)
        uint8_t *e = (uint8_t *)buf + (size_t)k * stride;
        memcpy(e, &g_mii_db[i], sizeof(mii_charinfo));
        if (stride > sizeof(mii_charinfo)) { uint32_t source = 0; memcpy(e + sizeof(mii_charinfo), &source, 4); }
    }
    for (int d = 0; (src & MII_SRC_DEFAULT) && buf && k < n && d < MII_DEFAULTS; d++, k++) {
        uint8_t *e = (uint8_t *)buf + (size_t)k * stride;
        mii_default((mii_charinfo *)e, d >= 3, d);
        if (stride > sizeof(mii_charinfo)) { uint32_t source = 1; memcpy(e + sizeof(mii_charinfo), &source, 4); }   // CharInfoElement: the CharInfo and its source (1 = default)
    }
    return k;
}
static int mii_count(int src) { return (src & MII_SRC_DATABASE ? mii_db() : 0) + (src & MII_SRC_DEFAULT ? MII_DEFAULTS : 0); }
enum { MII_TEX_SIZE = 0x64 + 0x1c * 327, MII_SHAPE_TABLES = 0x6c + 0x58 * 857 + 0x48 * 132 + 0x24 * 12, MII_MESH_AT = 0x14de0, MII_MESH = 0x20 };
_Static_assert(MII_TEX_SIZE == 0x2428 && MII_SHAPE_TABLES == 0x14dd4, "MiiModel stand-in layout");
static const uint8_t mii_mesh_z[] = {0x78, 0x01, 0x01, MII_MESH, 0, (uint8_t)~MII_MESH, 0xff, [7 ... 7 + MII_MESH - 1] = 0, 0x00, MII_MESH, 0x00, 0x01};   // zlib: stored block, Adler-32 of 32 zeros
enum { MII_SHAPE_SIZE = MII_MESH_AT + sizeof mii_mesh_z };
static void mii_shapes(uint8_t *b) {
    for (int i = 0; i < 857; i++) {
        uint32_t *e = (uint32_t *)(b + 0x6c + 0x58 * i);
        e[0] = MII_MESH_AT; e[1] = MII_MESH; e[2] = sizeof mii_mesh_z;   // data offset, inflated size, stored size
        e[4 + 5] = 8;                                                    // attribute 0 (offset 0) is one 8-byte vertex; attributes 1-4 absent
        e[14] = 0x10; e[15] = 6;                                         // index offset and size: three u16 indices
    }
    memcpy(b + MII_MESH_AT, mii_mesh_z, sizeof mii_mesh_z);
}
static uint8_t *mii_file(int parts, size_t size) {   // the bytes mii_write wrote
    uint8_t *b = calloc(1, size);
    for (int i = 0; b && i < parts; i++) { uint32_t page = 0x1000; memcpy(b + 0xc + 4 * i, &page, 4); memcpy(b + 0xc + 4 * parts + 4 * i, &page, 4); }
    if (b && parts == 12) mii_shapes(b);
    return b;
}
