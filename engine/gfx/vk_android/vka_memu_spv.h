// SPDX-FileCopyrightText: Copyright 2026 Hokkaido contributors (the compute mesh emulation: pavelgajdo/Hokkaido #569)
// SPDX-FileCopyrightText: Copyright 2026 Banana Native (this port)
// SPDX-License-Identifier: GPL-3.0-or-later
//
// NVN2 task and mesh programs as compute shaders, and the vertex shaders that draw what they wrote (vka_memu_spv.c). Plain C, no Vulkan: unit-tested on the Mac
// (engine/host/tests t_android_memu). The record and arena layout is vka_memu_abi.h's. GPL-3.0-or-later: see vka_memu_abi.h.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "../../include/pn_pso.h"   // PnMemuLayout; the vertex shader, the record words and the pixel shader side are Rust: crates/rt-pso/src/memu_vs.rs, memu_spv.rs

// The layout of a task or mesh module. 1 = known; 0 with the reason in err (a form the emulation does not take: lines, other built-in outputs, 16-bit outputs)
int vka_memu_layout_of(const uint32_t *w, size_t nw, PnMemuLayout *L, char *err, size_t errn);
// The task or mesh module w as a GLCompute module (malloc'd, *out_nw words; NULL with err): WorkgroupId.x + WorkgroupId.y x NumWorkgroups.x, push constant record; task writes
// payload + count at OpEmitMeshTasksEXT; mesh binary-searches its task, reads/copies payload, stores outputs into arena (no OpSetMeshOutputsEXT).
#define VKA_MEMU_CS_DIRECT_PAYLOAD 1u
uint32_t *vka_memu_cs_ex(const uint32_t *w, size_t nw, uint32_t flags, size_t *out_nw, char *err, size_t errn);
uint32_t *vka_memu_cs(const uint32_t *w, size_t nw, size_t *out_nw, char *err, size_t errn);
void vka_memu_stats_fmt(char *b, size_t n, uint64_t nd, uint64_t nb, uint64_t ns, uint64_t nk, uint64_t nc, uint64_t nx, uint64_t nr);
