// The stand-ins nvn_tex.c is built with
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_tex.h"

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
#ifdef NEW
#include "pn_engine_config.h"
static void set_env(const char *name, const char *value) { pn_rt_env_set_override(name, value); }
static int nvn_tex_write_linear(const nvn_texdesc *d, const nvn_texlayout *l, unsigned level, unsigned layer, int x, int y, int z, int w, int h, int depth, size_t row, uint8_t *to, const uint8_t *from,
                                size_t *stride, size_t *source, void (*prepare)(void *, size_t)) {
    PnTexStrides s = {.source = row}; PnTexLinearWrite done = pn_tex_write_linear(d, l, (PnTexRegion){level, layer, x, y, z, w, h, depth}, to, from, &s, prepare);
    if (done == PnTexLinearWrite_Written || done == PnTexLinearWrite_BadStride) { *stride = s.storage; *source = s.source; }
    return done;
}
#else
static const char *sparse3d;
static const char *pn_env_get(const char *name) { return !strcmp(name, "DM_SPARSE3D_STD") ? sparse3d : NULL; }
static void set_env(const char *name, const char *value) { (void)name; sparse3d = value; }
#endif
