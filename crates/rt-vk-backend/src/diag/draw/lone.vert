// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// One triangle over all of the target; the instance number tells the rounds of the check apart.
// glslc --target-env=vulkan1.1 -O lone.vert -o lone.vert.spv
#version 450
layout(location = 0) flat out int turn;
void main() {
    gl_Position = vec4(gl_VertexIndex == 1 ? 3.0 : -1.0, gl_VertexIndex == 2 ? 3.0 : -1.0, 0.0, 1.0);
    turn = gl_InstanceIndex;
}
