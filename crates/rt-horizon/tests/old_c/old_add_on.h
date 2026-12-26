// SPDX-License-Identifier: GPL-3.0-only
// The add-on content list of engine/host/hle_misc.c (aoc_load, h_aoc_List) as it was before crates/rt-horizon/src/add_on.rs, for compare_add_on.c: copied as it stood,
// only the folder's entries, the check that one opens and the place of the log line are the test's.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int g_aoc[2000], g_naoc = -1;
static int dm_aoc_usable(int index);
static char old_line[2000 * 5 + 1];
static int aoc_int_cmp(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
static void old_load(const char (*names)[24], int entries) {
    g_naoc = 0;
        for (int at = 0; at < entries && g_naoc < (int)(sizeof g_aoc / sizeof *g_aoc); at++) {
            const char *d_name = names[at];
            char *end; long i = strtol(d_name, &end, 10);
            if (d_name[0] >= '1' && d_name[0] <= '9' && (!*end || !strcmp(end, ".img") || !strcmp(end, ".nup") || !strcmp(end, ".nsp")) && i <= 2000) g_aoc[g_naoc++] = (int)i;
        }
        qsort(g_aoc, g_naoc, sizeof *g_aoc, aoc_int_cmp);
        int unique = 0; for (int i = 0; i < g_naoc; i++) if (!i || g_aoc[i] != g_aoc[i - 1]) g_aoc[unique++] = g_aoc[i];
        g_naoc = unique;
        int usable = 0; for (int i = 0; i < g_naoc; i++) if (dm_aoc_usable(g_aoc[i])) g_aoc[usable++] = g_aoc[i];
        g_naoc = usable;
    char *list = old_line; list[0] = 0; for (int i = 0; i < g_naoc; i++) snprintf(list + strlen(list), sizeof old_line - strlen(list), "%s%d", i ? "," : "", g_aoc[i]);
}
static int old_list(int *out, int off, int n) {
    int w = 0;
    for (int i = off < 0 ? 0 : off; i < g_naoc && w < n; i++) out[w++] = g_aoc[i];
    return w;
}
