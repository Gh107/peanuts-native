// SPDX-FileCopyrightText: Copyright 2026 Banana Native
// SPDX-License-Identifier: GPL-3.0-or-later
//
// Mesh draws through compute (vka_memu_draw.inc): which entry of a look-ahead's batch a draw being replayed takes. The batch holds the mesh draw records the look-ahead
// met, in walk order, one entry per meeting; the replay then meets them in the same order. One look-ahead can meet the same record more than once: the game calls one
// command list twice in a render pass with another program bound in between (Ocarina of Time draws a model's list for its depth prepass, then again for its colour
// pass). Each meeting has its own shaders and its own mesh output, so a draw takes the next entry of its record from the replay's cursor, which then moves past it; the
// first entry of the record (the old lookup) gave the colour draw the prepass's mesh output and vertex shader (peanuts-docs/reference/rendering.md "Mesh draws through compute
// matched to the wrong meeting of a record"). Rust, no Vulkan: unit-tested on the Mac (engine/host/tests t_android_memu).
#ifndef VKA_MEMU_ORDER_H
#define VKA_MEMU_ORDER_H
#include <stddef.h>
#include <stdint.h>

enum { VKA_MEMU_ORDER_MAX = 128 };
typedef struct { const void *p[VKA_MEMU_ORDER_MAX]; int n, next; } vka_memu_order;   // the records in walk order; next: the replay's cursor

void vka_memu_order_reset(vka_memu_order *o);
int vka_memu_order_add(vka_memu_order *o, const void *p);
int vka_memu_order_find(const vka_memu_order *o, const void *p);
int vka_memu_order_take(vka_memu_order *o, const void *p);
int vka_memu_order_cut(vka_memu_order *o, const uint16_t *bar, int bars);
#endif
