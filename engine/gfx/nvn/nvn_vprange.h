// The viewport range of a SetViewports or SetViewportSwizzles record: first and n inside NVN's 16 viewports. Checked where the game records (crates/rt-nvn/src/record/settings.rs) and again
// at replay (vka_dstate.c vka_state_op), since a record lives in the game's own command memory, which the game may overwrite after recording, and captures replay it
// (engine/host/tests/t_android_vprange.c). Unsigned, so first + n cannot overflow.
#pragma once

static inline int nvn_vp_range_ok(int first, int n) { return (unsigned)first <= 16 && (unsigned)n <= 16u - (unsigned)first; }
