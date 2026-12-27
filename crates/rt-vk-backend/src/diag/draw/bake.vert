// SPDX-License-Identifier: GPL-3.0-only
// One triangle over all of the target; pipe.bake_once draws it once into the BC3 target's RGBA32UI shadow.
// glslc --target-env=vulkan1.1 -O bake.vert -o bake.vert.spv
#version 450
void main() {
    vec2 p = vec2(gl_VertexIndex == 1 ? 3.0 : -1.0, gl_VertexIndex == 2 ? 3.0 : -1.0);
    gl_Position = vec4(p, 0.0, 1.0);
}
