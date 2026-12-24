// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/ue_malloc.rs against the C it was ported from (old_ue_malloc.h): rows whole and damaged, places in and around main's segments, and the
// vtable of every layout to both. Built and run by tests/test_ue_malloc_old_c.py.
#include <stdio.h>
#include "old_ue_malloc.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static const char *const builds[] = {"feae83dc9e9fb34c77d0a62f1fa9ae9f", "0123456789abcdef0123456789abcdef", "00000000000000000000000000000000", "ffffffffffffffffffffffffffffffff"};

static void spec_of(char *out, size_t size) {   // mostly up to three rows, then up to two bytes changed, taken out or put in
    size_t n = 0; out[0] = 0;
    for (unsigned k = R(R(20) ? 4 : 20); k; k--) {
        unsigned layout = R(UE_NLAYOUT); uint64_t at[4];
        for (int i = 0; i < 3; i++) at[i] = (rnd() >> R(57)) & ~(uint64_t)(R(30) ? 7 : 0);
        at[3] = R(40) ? 1 + R(UINT32_MAX) : rnd();
        int w = snprintf(out + n, size - n, "%s,%s,0x%llx,0x%llX,0x%llx,0x%llx%s", PICK(builds), uem_layout_name[layout], (unsigned long long)at[0], (unsigned long long)at[1],
                         (unsigned long long)at[2], (unsigned long long)at[3], k > 1 ? ";" : R(3) ? "" : ";;");
        if (w < 0 || (size_t)w >= size - n) { out[n] = 0; break; }
        n += (size_t)w;
    }
    for (unsigned k = R(3); k && n > 1 && n + 2 < size; k--) {
        static const char some[] = "0x,;aFg 9_";
        size_t i = R((unsigned)n);
        switch (R(3)) {
            case 0: out[i] = some[R(sizeof some - 1)]; break;
            case 1: memmove(out + i, out + i + 1, n - i); n--; break;
            default: memmove(out + i + 1, out + i, n - i + 1); out[i] = some[R(sizeof some - 1)]; n++;
        }
    }
}

static int same_text(const char *a, const char *b) { return a && b ? !strcmp(a, b) : a == b; }
static uint64_t near(uint64_t at) { return R(8) ? at + 8 * (uint64_t)R(5) - 16 + (R(6) ? 0 : R(8)) : rnd() >> R(57); }

int main(void) {
    static long found, none, refused, fits, not;
    for (int i = 0; i < 400000; i++) {
        static char spec[UEM_SPEC_SIZE + 200];
        spec_of(spec, R(50) ? UEM_SPEC_SIZE + 100 : 400);
        const char *build = R(50) ? PICK(builds) : NULL;
        struct uem_row a; PnUeRow b;
        memset(&a, 0x5a, sizeof a); memset(&b, 0x5a, sizeof b);
        int n = uem_parse(spec, build, &a), m = pn_hz_ue_row(spec, build, &b);
        SAME(n == m, "%d %d: %s", n, m, spec);
        SAME(a.layout == b.layout && a.obj == b.obj && a.vtable == b.vtable && a.cut == b.cut && a.cut_insn == b.cut_insn, "another row: %s", spec);
        if (n > 0) found++; else if (n) refused++; else none++;
    }
    struct uem_row a; PnUeRow b;
    SAME(uem_parse(NULL, builds[0], &a) == 0 && pn_hz_ue_row(NULL, builds[0], &b) == 0, "no spec");
    for (int i = 0; i < 400000; i++) {
        uint64_t text = 0x1000, ro = 0x1000, data = 0x2000, size = 0x3000;
        if (!R(10)) text = near(R(2) ? size : 0);
        if (!R(10)) ro = near(R(2) ? data : 0);
        if (!R(10)) data = near(R(2) ? size : 0);
        a = (struct uem_row){ (int)R(UE_NLAYOUT), near(R(2) ? data : size - 8), near(R(2) ? ro : size - 200), near(text - 4), 1 };
        b = (PnUeRow){ .layout = a.layout, .cut_insn = 1, .obj = a.obj, .vtable = a.vtable, .cut = a.cut };
        PnUeMain main_ = { text, ro, data, size };
        const char *x = uem_check(&a, (unsigned)k_lay[a.layout].nslot, text, ro, data, size), *y = pn_hz_ue_row_misfit(b, main_);
        SAME(same_text(x, y), "%s / %s", x ? x : "fits", y ? y : "fits");
        if (x) not++; else fits++;
        struct uem_row c; PnUeRow d;
        uint64_t cut = R(20) ? a.cut & ~3ull : 0;
        x = uem_rule_row(a.obj, a.vtable, cut, &c, (unsigned)k_lay[UE3].nslot, text, ro, data, size); y = pn_hz_ue_rule_row(a.obj, a.vtable, cut, main_, &d);
        SAME(same_text(x, y), "the rule's row: %s / %s", x ? x : "fits", y ? y : "fits");
        SAME(c.layout == d.layout && c.obj == d.obj && c.vtable == d.vtable && c.cut == d.cut && c.cut_insn == d.cut_insn, "the rule's row");
    }
    SAME(UE5 == PN_UE5 && UE4_27 == PN_UE4_27 && UE5_6 == PN_UE5_6 && UE3 == PN_UE3 && UE4_20 == PN_UE4_20, "the layouts' numbers");
    for (unsigned slot = 0; slot < 64; slot++) {
        int at = -1;
        for (int k = 0; k < UE_NLAYOUT; k++) if (k_lay[k].name == (int)slot) at = k;
        SAME(at == pn_hz_ue_layout_at(slot), "the name getter at %u", slot);
    }
    static char words[PN_UE_SLOTS + 16];   // the addresses stand for functions
    for (int k = 0; k < UE_NLAYOUT; k++) {
        void *guest[PN_UE_SLOTS], *fn[16], *x[PN_UE_SLOTS] = {0}; const void *y[PN_UE_SLOTS] = {0};
        for (int i = 0; i < PN_UE_SLOTS; i++) guest[i] = &words[i];
        for (int i = 0; i < 16; i++) fn[i] = &words[PN_UE_SLOTS + i];
        PnUeFns wide = { fn[0], fn[1], fn[2], fn[3], fn[4], fn[5], fn[6], fn[7] };
        PnUeFns narrow = { fn[M_32], NULL, fn[M_32 + M_REALLOC], NULL, fn[M_FREE], fn[M_32 + M_QUANTIZE], fn[M_32 + M_SIZE], fn[M_NOTHING] };
        old_fill(x, guest, k, fn);
        size_t n = pn_hz_ue_vtable(k, (const void *const *)guest, &wide, &narrow, y);
        SAME(n == (size_t)k_lay[k].nslot && !memcmp(x, y, sizeof x), "the vtable of %s", uem_layout_name[k]);
        SAME(!strcmp(uem_layout_name[k], pn_hz_ue_layout_name(k)), "the name of layout %d", k);
    }
    SAME(found > 20000 && none > 20000 && refused > 20000 && fits > 20000 && not > 20000, "too few of a kind: %ld %ld %ld, %ld %ld", found, none, refused, fits, not);
    if (failed) { printf("%d differences\n", failed); return 1; }
    puts("ue_malloc: as the old C");
    return 0;
}
