// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// One triangle an instance over all of the layer with its number, as a game fills a colour table's planes.
// glslc --target-env=vulkan1.1 -O layers.vert -o layers.vert.spv
#version 450
#extension GL_ARB_shader_viewport_layer_array : require
layout(location = 0) out vec4 colour;
void main() {
    vec2 p = vec2(gl_VertexIndex == 1 ? 3.0 : -1.0, gl_VertexIndex == 2 ? 3.0 : -1.0);
    gl_Position = vec4(p, 0.0, 1.0);
    gl_Layer = gl_InstanceIndex;
    colour = vec4(float(8 * gl_InstanceIndex + 1), float(255 - 8 * gl_InstanceIndex), 128.0, 255.0) / 255.0;
}
