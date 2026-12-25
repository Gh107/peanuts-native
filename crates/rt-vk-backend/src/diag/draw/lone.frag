// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Sixteenths, which every format of the check holds (conf_draw.rs `sixteenths`): by column, the same for every row, so that it does not matter where row 0 is.
// glslc --target-env=vulkan1.1 -O lone.frag -o lone.frag.spv
#version 450
layout(location = 0) flat in int turn;
layout(location = 0) out vec4 target;
void main() {
    int x = int(gl_FragCoord.x);
    target = vec4(float((x + turn) & 15), float((x / 16 + 2 * turn) & 15), float(turn & 15), 16.0) / 16.0;
}
