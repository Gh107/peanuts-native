// Peanuts Native: a link of the add-on folder whose target names a picked dump, for hle_fs.c. The companion's own reader is rt-companion's (src/host/services.rs).
#pragma once
#include <stdio.h>
#include <string.h>

// Both the companion and host pass a complete pinned link to the direct reader.
static inline int pn_aoc_pick(const char *target, int index) {
    char suffix[48];
    snprintf(suffix, sizeof suffix, "|aoc/%d|pick/", index);
    return !strncmp(target, "nsp:", 4) && strstr(target, suffix);
}
