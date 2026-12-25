// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// White; what the inputs add is far below a step of RGBA8, but keeps them alive.
// glslc --target-env=vulkan1.1 -O light.frag -o light.frag.spv
#version 450
layout(location = 0) in vec4 light;
layout(location = 1) in vec3 half_way;
layout(location = 0) out vec4 target;
void main() { target = vec4(1.0 - 1e-5 * abs(dot(light, vec4(1.0)) + dot(half_way, vec3(1.0)))); }
