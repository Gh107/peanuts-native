// SPDX-License-Identifier: GPL-3.0-only
#include <assert.h>
#include <stdint.h>
#include <stddef.h>

enum { NFG = 2, LSFG_MAX_GENERATIONS = 2 };
#define VK_NULL_HANDLE NULL
static int waits, idle, drops, views, releases;
static uint64_t now;
static uint64_t now_ns(void) { return now; }
static int vka_hung(void) { return 0; }
static int vka_queue_idle(void) { waits++; return idle; }
static void vka_tex_drop(void *p) { assert(p); drops++; }
static void release(void) { releases++; }
static void destroy(int dev, void *view, void *alloc) { assert(view); views++; }
static void pn_fg_pacer_init(int *p) { *p = 0; }
static struct { int dev; } V;
static struct { void (*vkDestroyImageView)(int, void *, void *); } vk = {destroy};
static struct backend { void (*free)(void); } backend = {release};
static struct {
    int built, pacer, out_period, longer_since;
    struct backend *be;
    struct { void *held; } fr[NFG];
    void *out[2], *out_view[2];
} F;
#include "teardown.inc"

int main(void) {
    F.built = 1;
    F.be = &backend;
    for (int i = 0; i < 2; i++) F.out[i] = F.out_view[i] = F.fr[i].held = &F.fr[i];
    assert(!teardown() && !teardown());
    assert(waits == 1 && F.built && !drops && !views && !releases);
    now = retry_teardown;
    idle = 1;
    assert(teardown() && teardown());
    assert(waits == 2 && !F.built && drops == 4 && views == 2 && releases == 1);
}
