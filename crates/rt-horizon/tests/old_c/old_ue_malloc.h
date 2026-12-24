// SPDX-License-Identifier: GPL-3.0-only
// The rows of engine/host/ue_malloc_row.h, and the slot layouts and vtable filling of engine/host/hle_uemalloc.c, as they were in C: compare_ue_malloc.c holds rt-horizon's ue_malloc to them.
#ifndef OLD_UE_MALLOC_H
#define OLD_UE_MALLOC_H
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// The slot layouts of hle_uemalloc.c (k_lay), by the names a profile row uses
enum { UE5, UE4_27, UE5_6, UE3, UE4_20, UE_NLAYOUT };   // UE4_20
static const char *const uem_layout_name[UE_NLAYOUT] = { [UE5] = "UE5", [UE4_27] = "UE4_27", [UE5_6] = "UE5_6", [UE3] = "UE3", [UE4_20] = "UE4_20" };

struct uem_row { int layout; uint64_t obj, vtable, cut; uint32_t cut_insn; };
#define UEM_SPEC_SIZE 1024

static inline int uem_hex(const char *s, uint64_t *v) {   // 0x and 1 to 16 hex digits, nothing else
    size_t n = strlen(s);
    if (n < 3 || n > 18 || s[0] != '0' || s[1] != 'x') return 0;
    for (const char *p = s + 2; *p; p++) if (!strchr("0123456789abcdefABCDEF", *p)) return 0;
    errno = 0; char *end; *v = strtoull(s + 2, &end, 16);
    return !errno && !*end;
}

// The row of main build `build` from spec: 1 (out holds it), 0 (no row for this build; spec empty or other builds only), -1 (spec malformed: any row of it, or two rows
// for one build, whichever build asks). A malformed spec gives -1 whatever build it names, so a typo never passes as "not this build"
static inline int uem_parse(const char *spec, const char *build, struct uem_row *out) {
    struct uem_row got = {0}; int found = 0, nrows = 0;
    char seen[UEM_SPEC_SIZE / 40][33];   // the builds of the rows so far (a row is longer than 40 bytes): one row per build
    if (!spec || !*spec) return 0;
    char buf[UEM_SPEC_SIZE];
    if (strlen(spec) >= sizeof buf) return -1;
    strcpy(buf, spec);
    char *rs = NULL;
    for (char *row = strtok_r(buf, ";", &rs); row; row = strtok_r(NULL, ";", &rs)) {
        char *f[7]; int n = 0; char *p = row;
        for (;;) {   // split on ',' keeping empty fields, so "a,,b" is refused
            if (n == 7) return -1;
            f[n++] = p; char *c = strchr(p, ',');
            if (!c) break;
            *c = 0; p = c + 1;
        }
        if (n != 6 || strlen(f[0]) != 32) return -1;
        for (const char *q = f[0]; *q; q++) if (!strchr("0123456789abcdef", *q)) return -1;
        int L = -1;
        for (int k = 0; k < UE_NLAYOUT; k++) if (!strcmp(f[1], uem_layout_name[k])) L = k;
        uint64_t obj, vt, cut, insn;
        if (L < 0 || !uem_hex(f[2], &obj) || !uem_hex(f[3], &vt) || !uem_hex(f[4], &cut) || !uem_hex(f[5], &insn) || !insn || insn > UINT32_MAX) return -1;
        if (obj % 8 || vt % 8 || cut % 4) return -1;
        for (int k = 0; k < nrows; k++) if (!strcmp(seen[k], f[0])) return -1;
        if (nrows == (int)(sizeof seen / sizeof seen[0])) return -1;
        memcpy(seen[nrows++], f[0], 33);
        if (build && !strcmp(f[0], build)) {
            found = 1; got = (struct uem_row){ L, obj, vt, cut, (uint32_t)insn };
        }
    }
    if (found) *out = got;
    return found;
}

// Why the row does not fit main (NULL: it does): the cut inside main's code, the vtable (nslot words) past the code and the object (one word) in the data, all inside the image
static inline const char *uem_check(const struct uem_row *r, unsigned nslot, uint64_t text_end, uint64_t ro_off, uint64_t data_off, uint64_t size) {
    if (text_end < 4 || !ro_off || !data_off || text_end > size || data_off > size) return "main has no segment table from the rewriter";
    if (r->cut > text_end - 4) return "its cut is not in main's code";
    if (r->vtable < ro_off || r->vtable > size || (size - r->vtable) / 8 < nslot) return "its vtable is not in main's read-only or data segments";
    if (r->obj < data_off || r->obj > size - 8) return "its object is not in main's data";
    return NULL;
}

// The rewriter's cut of Unreal Engine 3's GMalloc setup (patch_nso.py ue3_gmalloc_sites; fixups UE3_GMALLOC_OBJ, UE3_GMALLOC_VT, UE3_GMALLOC_CUT) as a row of layout UE3 (out), checked
// as a profile's row is: aligned and inside main (uem_check). The host then reads main's word at the cut, which must be a b (uem_cut_is_b): the rule's, not the setup's own code
static inline const char *uem_rule_row(uint64_t obj, uint64_t vt, uint64_t cut, struct uem_row *out, unsigned nslot, uint64_t text_end, uint64_t ro_off, uint64_t data_off, uint64_t size) {
    *out = (struct uem_row){ UE3, obj, vt, cut, 0 };
    if (!obj || !vt || !cut || obj % 8 || vt % 8 || cut % 4) return "the rewriter's cut is not aligned";
    return uem_check(out, nslot, text_end, ro_off, data_off, size);
}
static inline int uem_cut_is_b(uint32_t w) { return w >> 26 == 0x05; }

#include <stdbool.h>
static const struct { int name, nslot, malloc_, try_malloc, realloc_, try_realloc, free_, quantize, get_size, nothing[6]; bool size32; } k_lay[] = {
    [UE5] = { 22, 26, 6, 7, 8, 9, 10, 11, 12, { 13, 14, 15, 19 } },      // Trim, the TLS cache setup and teardown, DumpAllocatorStats
    [UE4_27] = { 19, 21, 3, 4, 5, 6, 7, 8, 9, { 10, 11, 12, 16 } },
    [UE5_6] = { 26, 32, 6, 7, 8, 9, 10, 13, 14, { 15, 16, 17, 18, 19, 23 } },   // Trim, the four TLS cache calls, DumpAllocatorStats
    [UE3] = { -1, 25, 4, 0, 5, 0, 6, 3, 20, { 13, 21, 22 }, true },   // the TLS cache flush and setup, Trim
    [UE4_20] = { 17, 18, 3, 0, 4, 0, 5, 6, 7, { 8, 9, 10, 14 } },   // Trim, the two TLS cache calls, DumpAllocatorStats; no TryMalloc / TryRealloc
};

// hle_uemalloc.c fill(): fn holds the host's functions, m_Malloc's first, m_Malloc32's from 8
enum { M_MALLOC, M_TRY_MALLOC, M_REALLOC, M_TRY_REALLOC, M_FREE, M_QUANTIZE, M_SIZE, M_NOTHING, M_32 };
static void old_fill(void **g_vt, const void *vtable, int L, void *const *fn) {
    memcpy(g_vt, vtable, sizeof g_vt[0] * (size_t)k_lay[L].nslot);
    bool s32 = k_lay[L].size32;
    g_vt[k_lay[L].malloc_] = s32 ? fn[M_32 + M_MALLOC] : fn[M_MALLOC]; g_vt[k_lay[L].realloc_] = s32 ? fn[M_32 + M_REALLOC] : fn[M_REALLOC];
    if (k_lay[L].try_malloc) g_vt[k_lay[L].try_malloc] = fn[M_TRY_MALLOC];
    if (k_lay[L].try_realloc) g_vt[k_lay[L].try_realloc] = fn[M_TRY_REALLOC];
    g_vt[k_lay[L].free_] = fn[M_FREE];
    g_vt[k_lay[L].quantize] = s32 ? fn[M_32 + M_QUANTIZE] : fn[M_QUANTIZE]; g_vt[k_lay[L].get_size] = s32 ? fn[M_32 + M_SIZE] : fn[M_SIZE];
    for (int s = 0; s < 6 && k_lay[L].nothing[s]; s++) g_vt[k_lay[L].nothing[s]] = fn[M_NOTHING];
}
#endif
