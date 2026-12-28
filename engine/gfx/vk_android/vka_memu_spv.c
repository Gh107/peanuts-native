// SPDX-FileCopyrightText: Copyright 2026 Hokkaido contributors (the compute mesh emulation: pavelgajdo/Hokkaido #569, emit_spirv_mesh.cpp EmitMeshEmulationVertex)
// SPDX-FileCopyrightText: Copyright 2026 Banana Native (this port)
// SPDX-License-Identifier: GPL-3.0-or-later
//
// NVN2 task and mesh programs drawn through compute (peanuts-docs/reference/rendering.md "Mesh draws through compute"). Hokkaido (a yuzu / Eden derived Switch 2 emulator,
// GPL-3.0-or-later) emits a mesh program as a compute shader from its IR when the device has no VK_EXT_mesh_shader: the program's output goes to a storage buffer, one
// block per workgroup, and a generated vertex shader pulls it as a triangle list; a task program runs as compute and writes its payload, and each mesh workgroup finds its
// task by a binary search of the tasks' first workgroups. This file ports that idea to this host, which has no IR at run time: it rewrites the library's own TaskEXT /
// MeshEXT modules (the translator's SpirvMeshEntry.cs form) into GLCompute modules at pipeline time, so every existing library plays as it is. The differences:
//   - the outputs are not copied from a stage buffer at the end: every store into an output (the translator's copy-out, or its direct plane stores) becomes stores of
//     its words into the arena at the vertex's or primitive's place, so the converted module uses no more workgroup memory than the mesh module did (Ocarina of Time's
//     mesh programs output up to 160 vertices of 15 vec4s, 38 KB: more than a compute workgroup has);
//   - triangles without per-primitive values are drawn indexed (the indices the arena's vertex numbers), so a vertex is shaded once rather than once per corner;
//     per-primitive values (flat inputs of the pixel shader) and points are drawn expanded, each corner its own vertex with its primitive's values;
//   - points (OutputPoints, CullPrimitiveEXT) and per-primitive outputs are taken; unwritten primitives are the translator's degenerate (0, 0, 0) triangles or culled points;
//   - a mesh workgroup's own index is its index among its task's (WorkgroupId), and without a task the draw's first workgroup is applied (it was not with VK_EXT_mesh_shader).
// GPL-3.0-or-later: see vka_memu_abi.h.
#include "vka_memu_spv.h"
#include <stdatomic.h>
#include <stdio.h>

static _Atomic uint64_t vka_memu_n_dp_hit, vka_memu_n_dp_fb;

int vka_memu_layout_of(const uint32_t *w, size_t nw, PnMemuLayout *layout, char *err, size_t errn) {
    return pn_pso_memu_layout_of(w, nw, layout, err, errn);
}

uint32_t *vka_memu_cs(const uint32_t *w, size_t nw, size_t *out_nw, char *err, size_t errn) {
    return vka_memu_cs_ex(w, nw, 0, out_nw, err, errn);
}

uint32_t *vka_memu_cs_ex(const uint32_t *w, size_t nw, uint32_t flags, size_t *out_nw, char *err, size_t errn) {
    uint32_t mode = 0;
    uint32_t *out = pn_pso_memu_cs(w, nw, flags, &mode, out_nw, err, errn);
    if (out && mode)
        atomic_fetch_add_explicit(mode == 1 ? &vka_memu_n_dp_hit : &vka_memu_n_dp_fb, 1, memory_order_relaxed);
    return out;
}

// ---------- Statistics ----------
void vka_memu_stats_fmt(char *b, size_t n, uint64_t nd, uint64_t nb, uint64_t ns, uint64_t nk, uint64_t nc, uint64_t nx, uint64_t nr) {
    static uint64_t nh0, nf0;
    uint64_t nh = atomic_load_explicit(&vka_memu_n_dp_hit, memory_order_relaxed);
    uint64_t nf = atomic_load_explicit(&vka_memu_n_dp_fb, memory_order_relaxed);
    if (!nb && !nd && nh == nh0 && nf == nf0) { if (n) b[0] = 0; return; }
    nh0 = nh;
    nf0 = nf;
    snprintf(b, n, "mesh draws through compute: %llu draws in %llu batches (%.1f a batch), %llu render passes split for one, %llu not prepared; %llu draws prepared past a game barrier (DM_VK_MESH_EMU_BAR), %llu of them dropped at a barrier that ended the pass; %llu compute barriers besides one full barrier a batch; direct payload %llu direct, %llu fallback",
             (unsigned long long)nd, (unsigned long long)nb, nb ? (double)nd / (double)nb : 0.0, (unsigned long long)ns, (unsigned long long)nk, (unsigned long long)nc, (unsigned long long)nx, (unsigned long long)nr, (unsigned long long)nh, (unsigned long long)nf);
}
