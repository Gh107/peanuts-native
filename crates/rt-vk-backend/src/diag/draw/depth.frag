// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// glslc --target-env=vulkan1.1 -O depth.frag -o depth.frag.spv
#version 450
layout(location = 0) out vec4 target;
void main() { target = vec4(0.25); }
