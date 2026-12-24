// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The textures' part of the Rust, set up for replay.c with today's headers: what it takes grows, and the program around the C from before the move has
// that time's
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "pn_engine_config.h"
#include "pn_vk_backend.h"
static void unused(void) { abort(); }
static void said(const char *l) { fprintf(stderr, "%s\n", l); abort(); }
void replay_formats(void *device, int (*decoded)(int), uint32_t (*memory_type)(uint32_t, uint32_t, uint32_t), void *const fns[7]) {
    static PnLiveControls live;
    PnVkbTexHost host; PnVkbTexDevice dev = {.device = device, .live = &live, .max_samplers = 4000, .max_aniso = 16, .max_lod_bias = 15, .astc = true, .astc_image = true};
    for (void (**f)(void) = (void *)&host; f < (void (**)(void))(&host + 1); f++) *f = unused;
    for (PnVkbFn *f = (void *)&dev.fns; f < (PnVkbFn *)(&dev.fns + 1); f++) *f = (PnVkbFn)unused;
    host.log = host.red = said; host.bcn_fallback = decoded; host.memory_type = memory_type;
    dev.fns.format_properties = (PnVkbFn)fns[0]; dev.fns.create_image = (PnVkbFn)fns[1]; dev.fns.destroy_image = (PnVkbFn)fns[2]; dev.fns.image_requirements = (PnVkbFn)fns[3];
    dev.fns.allocate_memory = (PnVkbFn)fns[4]; dev.fns.free_memory = (PnVkbFn)fns[5]; dev.fns.bind_image_memory = (PnVkbFn)fns[6];
    if (!pn_vkb_tex_init(&host, &dev)) abort();
}
