// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The vertex shaders of gfx.depth_equal: the same triangles from the same sums, once alone and once (LIT) with outputs that use the same products, as a game's
// depth pass and its lighting pass do.
// glslc --target-env=vulkan1.1 -O0 -fshader-stage=vert equal.glsl -o equal.vert.spv; with -DLIT: equal_lit.vert.spv (-O fuses them itself)
// A compiler that fuses the multiplies and adds of the two differently gives them different depths.
#version 450
#ifdef LIT
layout(location = 0) out vec4 light;
layout(location = 1) out vec3 half_way;
#endif
float part(int n, float by) { return fract(float(n) * by); }
void main() {
    int tri = gl_VertexIndex / 3, corner = gl_VertexIndex % 3;
    float turn = float(gl_InstanceIndex) * 0.37 + 0.2;
    vec3 at = vec3(part(tri, 0.61803) * 2.2 - 1.1, part(tri, 0.41421) * 2.2 - 1.1, part(tri, 0.73205));
    vec3 p = at + 0.31 * vec3(part(corner * 5 + tri, 0.271) - 0.4, part(corner * 7 + tri, 0.523) - 0.4, part(corner * 3 + tri, 0.377) - 0.5);
    float c = 0.9 + 0.01 * turn, s = 0.13 * turn;
    vec4 row0 = vec4(c, -s, 0.07, 0.013), row1 = vec4(s, c, -0.05, 0.021), row2 = vec4(0.11, 0.09, 0.31, 0.47), row3 = vec4(0.03, -0.02, 0.17, 1.09);
    float x0 = p.x * row0.x, x1 = p.y * row0.y, x2 = p.z * row0.z;
    float y0 = p.x * row1.x, y1 = p.y * row1.y, y2 = p.z * row1.z;
    float z0 = p.x * row2.x, z1 = p.y * row2.y, z2 = p.z * row2.z;
    float w0 = p.x * row3.x, w1 = p.y * row3.y, w2 = p.z * row3.z;
    gl_Position = vec4(x0 + x1 + x2 + row0.w, y0 + y1 + y2 + row1.w, z0 + z1 + z2 + row2.w, w0 + w1 + w2 + row3.w);
#ifdef LIT
    light = vec4(z0 + 0.5 * z1, z2 * w0, w1 + z1, x0 * y1);
    half_way = vec3(z1 + z2, w2 * z2 + z0, x1 + y2);
#endif
}
