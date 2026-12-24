// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// One triangle an instance over all of a layer of its own. glslc --target-env=vulkan1.1 -O layers.vert -o layers.vert.spv
#version 450
#extension GL_ARB_shader_viewport_layer_array : require
layout(location = 0) out vec4 colour;
out More { layout(location = 1) vec4 place; } more;
layout(location = 2) flat out uvec2 plane;
layout(location = 2, component = 2) flat out uvec2 corner;
out gl_PerVertex { vec4 gl_Position; float gl_PointSize; float gl_ClipDistance[1]; };
void main() {
    vec2 p = vec2(gl_VertexIndex == 1 ? 3.0 : -1.0, gl_VertexIndex == 2 ? 3.0 : -1.0);
    gl_Position = vec4(p, 0.0, 1.0);
    gl_PointSize = 1.0;
    gl_ClipDistance[0] = 1.0;
    gl_Layer = gl_InstanceIndex;
    plane = uvec2(gl_InstanceIndex, 7u);
    corner = uvec2(gl_VertexIndex, 9u);
    more.place = gl_Position;
    colour = vec4(float(gl_InstanceIndex & 3) / 3.0, float(gl_InstanceIndex >> 2 & 7) / 7.0, float(gl_InstanceIndex) / 31.0, 1.0);
}
