// byte ranges consumed by Vulkan draw input, independent of device state.
#pragma once
#include <stdint.h>

// A direct draw starts at index 0 of this binding. For an indirect draw both
// firstIndex and indexCount are GPU inputs: bind every complete mapped index.
static inline uint64_t vkdi_index_span(uint64_t mapped, unsigned width, uint32_t count, int indirect) {
    uint64_t bytes = (uint64_t)count * width;
    return indirect ? mapped & ~(uint64_t)(width - 1) : bytes <= mapped ? bytes : 0;
}

static inline uint64_t vkdi_arg_span(uint32_t n, uint32_t stride, uint32_t record_bytes) {
    return n ? (uint64_t)(n - 1) * stride + record_bytes : 0;
}

// 1: quads as triangles; 2: a closed line strip. Reject a result that cannot
// be expressed by vkCmdDrawIndexed before allocating or writing its indices.
static inline uint32_t vkdi_expanded_count(int expand, uint32_t count) {
    uint64_t n = expand == 1 ? (uint64_t)(count / 4) * 6 : (uint64_t)count + 1;
    return count && n <= UINT32_MAX ? (uint32_t)n : 0;
}

// An indirect quad draw's record {count, instances, first, base instance} as indexed indirect arguments over a shared list of
// quad indices (quadind.comp is this rule on the GPU). A count past the list is no real draw: it draws nothing.
#define VKDI_QUADS_MAX 65536u
static inline void vkdi_quad_args(const uint32_t rec[4], uint32_t max_quads, uint32_t out[5]) {
    uint32_t quads = rec[0] / 4; int ok = quads <= max_quads;
    out[0] = ok ? quads * 6 : 0; out[1] = ok ? rec[1] : 0; out[2] = 0; out[3] = rec[2]; out[4] = rec[3];
}
