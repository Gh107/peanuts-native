// SPDX-License-Identifier: GPL-3.0-only
// One BC3 block per shadow texel: block (x, y)'s four words (conf_draw.rs pipe.bake_once).
// glslc --target-env=vulkan1.1 -O bake.frag -o bake.frag.spv
#version 450
layout(location = 0) out uvec4 target;
void main() {
    uvec2 b = uvec2(gl_FragCoord.xy);
    target = uvec4(b.x, b.y, 0xB10C0000u | (b.x ^ b.y), 0xFFFFFFFFu);
}
