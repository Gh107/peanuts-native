// the overlay's frame-time bars drawn by the host, one new bar per game frame (crates/rt-companion graph.rs). The launcher still draws the whole stats block twice a
// second (Native.overlaySet slot 1); it tells the host where the bars sit in that bitmap (Bridge.graphRect), and the host paints fresh bars there on every presented game frame.
#pragma once

// The host's overlay (vka_present.c): weak, so a host without it passes NULL
__attribute__((weak)) int nxhost_overlay_set(int slot, const void *px, int w, int h, int stride);
__attribute__((weak)) int nxhost_overlay_state(void);
// Once per presented game frame (peanuts_tick): the bars of the newest frames into the kept copy of the block, which is handed to the host's overlay
void pn_graph_frame(int (*set)(int slot, const void *px, int w, int h, int stride), int (*state)(void));
// The block the launcher set for slot 1 (the host's nxhost_overlay_set arguments): keeps a copy and paints the current bars into it and into px
void peanuts_ovl_block(int slot, void *px, int w, int h, int stride);
// The corner of an overlay slot for the host's present: the launcher's choice for slot 1, and the build tag (slot 0) out of the way of a top-left block
int peanuts_ovl_corner(int slot, int dflt);
