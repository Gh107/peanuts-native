// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// glslc --target-env=vulkan1.1 -O layers.frag -o layers.frag.spv
#version 450
layout(location = 0) in vec4 colour;
layout(location = 0) out vec4 target;
void main() { target = colour; }
