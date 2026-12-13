// Where the handles of a shader's dynamic texture arrays come from, read from its translated module, free of Vulkan so a unit test can check it.
// Ryujinx's fallback for a buffer-texture handle it cannot trace to one slot is a 32-entry array of buffer textures and one of samplers (<stage>_tb_cb0_40000000,
// <stage>_s_cb0_40000000: DMSH_VK_KIND_TEX_DYN / SAMP_DYN), indexed by the handle's texture ID (low 20 bits) and sampler ID (high 12), capped at 31. The replay
// binds slot k at element k and fills that shader's c2 handle tables with slot indices (vka_bind.c), so the shader's own arithmetic lands on the slot it read,
// which is right only when every handle that reaches those indices was read from c2's texture or sampler tables. A handle from the game's own uniform or storage
// buffers would index the array by its real texture ID instead. The profile key tex_dyn_slots used to say so per game; this proves it per shader.
// The proof follows each index of the arrays back through the module: integer moves and bit operations, selects, phis, GLSL min / max / clamp, and the
// translator's function-local registers (the stores that can reach each load, path by path). A path whose branch contradicts a condition the use itself is
// under is left out, for conditions computed outside every loop (Unreal's particle vertex factories keep the handle register live on paths where the read does
// not run, holding other values). Each source must be a constant or a load of a c2 word at a constant offset inside the texture (0x20-0x11f), separate texture
// or separate sampler table (0x168-0x967), at a handle word (offset a multiple of 8). Anything else is not proven: the shader stays refused, as before.
#ifndef VKA_DYNSRC_H
#define VKA_DYNSRC_H
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define VKDS_FMAX 8          // conditions kept per path (more are dropped: fewer paths left out, never a wrong one)
#define VKDS_BUDGET 4000000  // steps per module before it is given up as not proven
#define VKDS_DEPTH 400       // nesting of the value walk

typedef struct { uint8_t n; uint32_t f[VKDS_FMAX]; } vkds_facts;   // (condition id << 1 | polarity), sorted
typedef struct { uint32_t to, from, cond; uint8_t pol; } vkds_edge;  // cond 0: an unconditional edge
typedef struct { uint64_t k; int8_t v; } vkds_memo;                  // v: 1 proven, 0 not, 2 in progress (taken as proven: the cycle adds no source)
typedef struct {
    const uint32_t *w; size_t nw; uint32_t bound;
    uint32_t *ins_w;           // instruction i: its word offset
    uint32_t nins;
    int32_t *def;              // id → the instruction defining it, -1
    uint8_t *sc;               // id → storage class + 1 of an OpVariable, 0
    uint8_t *achain;           // id → a Function / Private variable some access chain takes apart (not a plain register)
    uint8_t *variant;          // id → defined in a loop (its value can differ between iterations: no condition taken from it)
    int32_t *bind, *set;       // id → Binding / DescriptorSet decoration, -1
    int32_t *blk_of;           // instruction → its block, -1
    uint32_t *blk_first, *blk_last, nblk;
    int32_t *label_blk;        // label id → block
    vkds_edge *e; uint32_t ne, *pred_off, *pred_idx;   // edges into each block (CSR by the target block)
    vkds_facts *must; uint8_t *must_set;                // conditions true on every path into a block
    vkds_memo *memo; uint32_t memo_cap, memo_n;
    uint32_t c2;               // the c2 variable, 0 none
    uint64_t steps; int fail; char why[160];
    uint32_t offs[16]; int noffs;   // the c2 offsets the indices read (the first 16)
} vkds;

static inline uint32_t vkds_op(const vkds *d, uint32_t i) { return d->w[d->ins_w[i]] & 0xffff; }
static inline uint32_t vkds_wc(const vkds *d, uint32_t i) { return d->w[d->ins_w[i]] >> 16; }
static inline const uint32_t *vkds_a(const vkds *d, uint32_t i) { return d->w + d->ins_w[i] + 1; }
static inline void vkds_no(vkds *d, const char *fmt, uint32_t x) { if (!d->fail) { d->fail = 1; snprintf(d->why, sizeof d->why, fmt, x); } }

static inline int vkds_has(const vkds_facts *f, uint32_t x) { for (int i = 0; i < f->n; i++) if (f->f[i] == x) return 1; return 0; }
static inline vkds_facts vkds_add(vkds_facts f, uint32_t x) {
    if (vkds_has(&f, x) || f.n >= VKDS_FMAX) return f;
    int i = f.n++; while (i > 0 && f.f[i - 1] > x) { f.f[i] = f.f[i - 1]; i--; } f.f[i] = x; return f;
}
static inline vkds_facts vkds_meet(const vkds_facts *a, const vkds_facts *b) {
    vkds_facts r = {0}; for (int i = 0; i < a->n; i++) if (vkds_has(b, a->f[i])) r.f[r.n++] = a->f[i]; return r;
}
static inline int vkds_eq(const vkds_facts *a, const vkds_facts *b) { return a->n == b->n && !memcmp(a->f, b->f, a->n * sizeof a->f[0]); }
static inline uint64_t vkds_fhash(const vkds_facts *f) { uint64_t h = 1469598103934665603ull; for (int i = 0; i < f->n; i++) h = (h ^ f->f[i]) * 1099511628211ull; return h; }

// A condition as (base id, polarity) through OpLogicalNot; 0 when it is taken from a loop (not usable)
static inline uint32_t vkds_canon(const vkds *d, uint32_t c, int pol) {
    for (int g = 0; g < 64 && c < d->bound; g++) {
        int32_t i = d->def[c]; if (i < 0 || vkds_op(d, (uint32_t)i) != 168 /* OpLogicalNot */) break;
        c = vkds_a(d, (uint32_t)i)[2]; pol = !pol;
    }
    if (c >= d->bound || d->variant[c]) return 0;
    return c << 1 | (uint32_t)(pol != 0);
}
static inline uint32_t vkds_edge_fact(const vkds *d, const vkds_edge *e) { return e->cond ? vkds_canon(d, e->cond, e->pol) : 0; }

static int8_t *vkds_memo_slot(vkds *d, uint64_t k, int *fresh) {
    if (d->memo_n * 2 >= d->memo_cap) {
        uint32_t nc = d->memo_cap ? d->memo_cap * 2 : 4096; vkds_memo *n = (vkds_memo *)calloc(nc, sizeof *n);
        if (!n) return NULL;
        for (uint32_t i = 0; i < d->memo_cap; i++) if (d->memo[i].k) { uint32_t j = (uint32_t)(d->memo[i].k * 0x9E3779B97F4A7C15ull >> 40) & (nc - 1); while (n[j].k) j = (j + 1) & (nc - 1); n[j] = d->memo[i]; }
        free(d->memo); d->memo = n; d->memo_cap = nc;
    }
    uint32_t j = (uint32_t)(k * 0x9E3779B97F4A7C15ull >> 40) & (d->memo_cap - 1);
    while (d->memo[j].k && d->memo[j].k != k) j = (j + 1) & (d->memo_cap - 1);
    *fresh = !d->memo[j].k; if (*fresh) { d->memo[j].k = k; d->memo_n++; }
    return &d->memo[j].v;
}

static int vkds_src(vkds *d, uint32_t id, vkds_facts F, int depth);

// The values the stores to register var can leave for a load at instruction at (in block b), on the paths F allows: each checked with vkds_src
static int vkds_reach(vkds *d, uint32_t var, uint32_t b, uint32_t at, vkds_facts F, int depth) {
    for (uint32_t i = at; i-- > d->blk_first[b];) {
        if (vkds_op(d, i) == 62 /* OpStore */ && vkds_a(d, i)[0] == var) return vkds_src(d, vkds_a(d, i)[1], F, depth + 1);
    }
    typedef struct { uint32_t b; vkds_facts f; } item;
    uint32_t cap = 256, n = 0, scap = 1024, sn = 0; item *st = (item *)malloc(cap * sizeof *st); uint64_t *seen = (uint64_t *)calloc(scap, sizeof *seen);
    if (!st || !seen) { free(st); free(seen); vkds_no(d, "out of memory%.0u", 0); return 0; }
    int ok = 1;
#define VKDS_PUSH_PREDS(blk, facts) \
    for (uint32_t q = d->pred_off[blk]; q < d->pred_off[(blk) + 1]; q++) { \
        const vkds_edge *e = &d->e[d->pred_idx[q]]; uint32_t ef = vkds_edge_fact(d, e); vkds_facts nf = (facts); \
        if (ef && vkds_has(&nf, ef ^ 1)) continue; \
        if (ef) nf = vkds_add(nf, ef); \
        if (n == cap) { item *t = (item *)realloc(st, (cap *= 2) * sizeof *st); if (!t) { ok = 0; break; } st = t; } \
        st[n].b = (uint32_t)d->label_blk[e->from]; st[n].f = nf; n++; }
    VKDS_PUSH_PREDS(b, F)
    while (ok && n && !d->fail) {
        item it = st[--n];
        if (++d->steps > VKDS_BUDGET) { vkds_no(d, "more than %u steps", VKDS_BUDGET); ok = 0; break; }
        if (d->must_set[it.b]) {   // a block every path into which contradicts the use's conditions is never on its way; its own conditions hold from there up
            int bad = 0; for (int k = 0; k < d->must[it.b].n; k++) bad |= vkds_has(&it.f, d->must[it.b].f[k] ^ 1);
            if (bad) continue;
            for (int k = 0; k < d->must[it.b].n; k++) it.f = vkds_add(it.f, d->must[it.b].f[k]);
        }
        uint64_t key = ((uint64_t)it.b << 40 ^ vkds_fhash(&it.f)) | 1;
        if (sn * 2 >= scap) {
            uint32_t nc = scap * 2; uint64_t *t = (uint64_t *)calloc(nc, sizeof *t); if (!t) { ok = 0; break; }
            for (uint32_t i = 0; i < scap; i++) if (seen[i]) { uint32_t j = (uint32_t)(seen[i] * 0x9E3779B97F4A7C15ull >> 40) & (nc - 1); while (t[j]) j = (j + 1) & (nc - 1); t[j] = seen[i]; }
            free(seen); seen = t; scap = nc;
        }
        uint32_t j = (uint32_t)(key * 0x9E3779B97F4A7C15ull >> 40) & (scap - 1);
        while (seen[j] && seen[j] != key) j = (j + 1) & (scap - 1);
        if (seen[j]) continue;
        seen[j] = key; sn++;
        int hit = 0;
        for (uint32_t i = d->blk_last[it.b] + 1; i-- > d->blk_first[it.b];)
            if (vkds_op(d, i) == 62 && vkds_a(d, i)[0] == var) { hit = 1; if (!vkds_src(d, vkds_a(d, i)[1], it.f, depth + 1)) ok = 0; break; }
        if (hit || d->pred_off[it.b] == d->pred_off[it.b + 1]) continue;   // a store, or the function's entry (the register's initial value: no source)
        VKDS_PUSH_PREDS(it.b, it.f)
    }
#undef VKDS_PUSH_PREDS
    free(st); free(seen);
    return ok && !d->fail;
}

static int vkds_cval(const vkds *d, uint32_t id, uint32_t *v) {
    if (id >= d->bound || d->def[id] < 0) return 0;
    uint32_t i = (uint32_t)d->def[id];
    if (vkds_op(d, i) != 43 /* OpConstant */ || vkds_wc(d, i) < 4) return 0;
    *v = vkds_a(d, i)[2]; return 1;
}

static int vkds_src(vkds *d, uint32_t id, vkds_facts F, int depth) {
    if (d->fail) return 0;
    if (depth > VKDS_DEPTH) { vkds_no(d, "a value nested deeper than %u", VKDS_DEPTH); return 0; }
    if (++d->steps > VKDS_BUDGET) { vkds_no(d, "more than %u steps", VKDS_BUDGET); return 0; }
    if (id >= d->bound || d->def[id] < 0) { vkds_no(d, "id %u has no definition", id); return 0; }
    uint32_t i = (uint32_t)d->def[id], op = vkds_op(d, i), wc = vkds_wc(d, i); const uint32_t *a = vkds_a(d, i);
    switch (op) {
    case 1: case 41: case 42: case 43: case 44: case 46: return 1;   // OpUndef, OpConstantTrue / False, OpConstant, OpConstantComposite, OpConstantNull: no source
    default: break;
    }
    uint64_t key = ((uint64_t)id << 32 ^ vkds_fhash(&F)) | 1; int fresh; int8_t *m = vkds_memo_slot(d, key, &fresh);
    if (!m) { vkds_no(d, "out of memory%.0u", 0); return 0; }
    if (!fresh) return *m != 0;
    *m = 2;
    int ok = 1;
    switch (op) {
    case 124: case 113: case 114: case 83:   // OpBitcast, OpUConvert, OpSConvert, OpCopyObject
        ok = vkds_src(d, a[2], F, depth + 1); break;
    case 197: case 198: case 199: case 194: case 195: case 196: case 128:   // OpBitwiseOr / Xor / And, OpShiftRightLogical / Arithmetic, OpShiftLeftLogical, OpIAdd
        ok = vkds_src(d, a[2], F, depth + 1) && vkds_src(d, a[3], F, depth + 1); break;
    case 201: case 202:   // OpBitFieldSExtract / UExtract
        ok = vkds_src(d, a[2], F, depth + 1) && vkds_src(d, a[3], F, depth + 1) && vkds_src(d, a[4], F, depth + 1); break;
    case 169: {   // OpSelect: each side on the condition that picks it
        uint32_t c = vkds_canon(d, a[2], 1);
        if (!c || !vkds_has(&F, c ^ 1)) ok = vkds_src(d, a[3], c ? vkds_add(F, c) : F, depth + 1);
        if (ok && (!c || !vkds_has(&F, c))) ok = vkds_src(d, a[4], c ? vkds_add(F, c ^ 1) : F, depth + 1);
        break; }
    case 245: {   // OpPhi: each input on the edge it comes by
        int32_t b = d->blk_of[i];
        for (uint32_t k = 2; ok && k + 1 < wc - 1; k += 2) {   // operands a[2..wc-2]: value, parent pairs
            uint32_t pb = a[k + 1], ef = 0;
            if (b >= 0) for (uint32_t q = d->pred_off[b]; q < d->pred_off[b + 1]; q++) { const vkds_edge *e = &d->e[d->pred_idx[q]]; if (e->from == pb) { ef = vkds_edge_fact(d, e); break; } }
            if (ef && vkds_has(&F, ef ^ 1)) continue;
            ok = vkds_src(d, a[k], ef ? vkds_add(F, ef) : F, depth + 1);
        }
        break; }
    case 12: {   // OpExtInst: GLSL.std.450 UMin 38, SMin 39, UMax 41, SMax 42, UClamp 44, SClamp 45 (each operand's source)
        uint32_t x = a[3];
        if (x != 38 && x != 39 && x != 41 && x != 42 && x != 44 && x != 45) { vkds_no(d, "GLSL.std.450 instruction %u", x); ok = 0; break; }
        for (uint32_t k = 4; ok && k < wc - 1; k++) ok = vkds_src(d, a[k], F, depth + 1);
        break; }
    case 61: {   // OpLoad
        uint32_t p = a[2];
        if (p < d->bound && (d->sc[p] == 7 + 1 || d->sc[p] == 6 + 1)) {   // a register (Function / Private variable)
            if (d->achain[p]) { vkds_no(d, "a register %u taken apart by an access chain", p); ok = 0; break; }
            int32_t b = d->blk_of[i]; if (b < 0) { vkds_no(d, "load %u outside a block", id); ok = 0; break; }
            ok = vkds_reach(d, p, (uint32_t)b, i, F, depth);
            break;
        }
        int32_t pi = p < d->bound ? d->def[p] : -1;
        if (pi >= 0 && (vkds_op(d, (uint32_t)pi) == 65 || vkds_op(d, (uint32_t)pi) == 66) && d->c2 && vkds_a(d, (uint32_t)pi)[2] == d->c2) {
            const uint32_t *ac = vkds_a(d, (uint32_t)pi); uint32_t n = vkds_wc(d, (uint32_t)pi) - 4, m0, el, comp;
            if (n != 3 || !vkds_cval(d, ac[3], &m0) || m0 || !vkds_cval(d, ac[4], &el) || !vkds_cval(d, ac[5], &comp) || comp > 3) {
                vkds_no(d, "a c2 word at a computed offset (load %u)", id); ok = 0; break; }
            uint32_t o = el * 16 + comp * 4;
            if (d->noffs < 16) { int s = 0; for (int k = 0; k < d->noffs; k++) s |= d->offs[k] == o; if (!s) d->offs[d->noffs++] = o; }
            if (o % 8 || !((o >= 0x20 && o < 0x120) || (o >= 0x168 && o < 0x968))) { vkds_no(d, "c2 byte %#x, outside its handle tables", o); ok = 0; }
            break;
        }
        vkds_no(d, "a load of id %u, not a c2 word", p); ok = 0; break; }
    default:
        vkds_no(d, "SPIR-V instruction %u on the way to the index", op); ok = 0; break;
    }
    // look the slot up again: a deeper call may have moved the table
    int f2; int8_t *m2 = vkds_memo_slot(d, key, &f2); if (m2) *m2 = (int8_t)(ok != 0);
    return ok;
}

static void vkds_free(vkds *d) {
    free(d->ins_w); free(d->def); free(d->sc); free(d->achain); free(d->variant); free(d->bind); free(d->set); free(d->blk_of); free(d->blk_first); free(d->blk_last);
    free(d->label_blk); free(d->e); free(d->pred_off); free(d->pred_idx); free(d->must); free(d->must_set); free(d->memo);
}

// The proof for module w (nw words): 1 when every index of the arrays at set 0 bindings dyn[0..ndyn) comes only from c2's handle tables (c2_binding: the c2
// uniform block's set 0 binding, or -1 when the shader has none), 0 when not (the reason in why), -1 when the words are no module this can read.
// *sites: the accesses of the arrays checked; offs / noffs (may be NULL): the c2 byte offsets they read, the first 16
static int vkds_prove(const uint32_t *w, size_t nw, int c2_binding, const uint32_t *dyn, int ndyn, int *sites, uint32_t *offs, int *noffs, char *why, size_t whyn) {
    if (sites) *sites = 0;
    if (noffs) *noffs = 0;
    if (why && whyn) why[0] = 0;
    if (nw < 5 || w[0] != 0x07230203u || !w[3] || w[3] > (1u << 22)) { if (why) snprintf(why, whyn, "not a SPIR-V module"); return -1; }
    vkds D, *d = &D; memset(d, 0, sizeof D); d->w = w; d->nw = nw; d->bound = w[3];
    uint32_t cap = 0;
    for (size_t p = 5; p < nw;) { uint32_t c = w[p] >> 16; if (!c || p + c > nw) { if (why) snprintf(why, whyn, "a truncated instruction"); return -1; } p += c; cap++; }
    d->ins_w = (uint32_t *)malloc(cap * sizeof *d->ins_w); d->blk_of = (int32_t *)malloc(cap * sizeof *d->blk_of);
    d->def = (int32_t *)malloc(d->bound * sizeof *d->def); d->bind = (int32_t *)malloc(d->bound * sizeof *d->bind); d->set = (int32_t *)malloc(d->bound * sizeof *d->set);
    d->label_blk = (int32_t *)malloc(d->bound * sizeof *d->label_blk);
    d->sc = (uint8_t *)calloc(d->bound, 1); d->achain = (uint8_t *)calloc(d->bound, 1); d->variant = (uint8_t *)calloc(d->bound, 1);
    d->blk_first = (uint32_t *)malloc((cap + 1) * sizeof *d->blk_first); d->blk_last = (uint32_t *)malloc((cap + 1) * sizeof *d->blk_last);
    d->e = (vkds_edge *)malloc((cap * 2 + 1) * sizeof *d->e);
    int r = -1;
    if (!d->ins_w || !d->blk_of || !d->def || !d->bind || !d->set || !d->label_blk || !d->sc || !d->achain || !d->variant || !d->blk_first || !d->blk_last || !d->e) {
        if (why) snprintf(why, whyn, "out of memory");
        goto out;
    }
    for (uint32_t k = 0; k < d->bound; k++) d->def[k] = d->bind[k] = d->set[k] = d->label_blk[k] = -1;
    int32_t cur = -1; uint32_t esw = 0, curl = 0;
    for (size_t p = 5; p < nw; p += w[p] >> 16) {
        uint32_t i = d->nins++, op = w[p] & 0xffff, c = w[p] >> 16; const uint32_t *a = w + p + 1;
        d->ins_w[i] = (uint32_t)p;
        if (op == 71 && c >= 4 && a[0] < d->bound) { if (a[1] == 33) d->bind[a[0]] = (int32_t)a[2]; if (a[1] == 34) d->set[a[0]] = (int32_t)a[2]; }   // OpDecorate Binding / DescriptorSet
        if (op == 248 && c >= 2 && a[0] < d->bound) {   // OpLabel: a block
            cur = (int32_t)d->nblk++; d->blk_first[cur] = i; d->blk_last[cur] = i; d->label_blk[a[0]] = cur; curl = a[0];
        }
        if (op == 56) cur = -1;   // OpFunctionEnd
        d->blk_of[i] = cur; if (cur >= 0) d->blk_last[cur] = i;
        if (op == 59 && c >= 4 && a[1] < d->bound) d->sc[a[1]] = (uint8_t)(a[2] + 1);   // OpVariable
        // the result id: instructions with a result type have it second, a few without have it first
        int rpos = -1;
        switch (op) {
        case 59: case 61: case 65: case 66: case 124: case 113: case 114: case 83: case 197: case 198: case 199: case 194: case 195: case 196: case 128: case 129: case 130:
        case 131: case 132: case 133: case 134: case 135: case 136: case 137: case 138: case 139: case 140: case 141: case 169: case 245: case 12: case 201: case 202: case 168:
        case 1: case 41: case 42: case 43: case 44: case 46: case 81: case 82: case 57: case 55: case 77: case 78: case 79: case 80: case 86: case 87: case 95: case 96: case 100:
        case 101: case 109: case 110: case 111: case 112: case 115: case 116: case 117: case 118: case 119: case 120: case 121: case 122: case 123: case 126: case 127:
        case 142: case 143: case 144: case 145: case 146: case 147: case 148: case 149: case 150: case 151: case 152: case 153: case 154: case 155: case 156: case 157:
        case 164: case 165: case 166: case 167: case 170: case 171: case 172: case 173: case 174: case 175: case 176: case 177: case 178: case 179: case 180: case 181:
        case 182: case 183: case 184: case 185: case 186: case 187: case 188: case 189: case 190: case 191: case 200: case 203: case 204: case 205: case 227: case 228:
        case 229: case 230: case 231: case 232: case 233: case 234: case 235: case 236: case 237: case 238: case 239: case 240: case 241: case 242:
            rpos = 1; break;
        default: break;
        }
        if (rpos > 0 && c > (uint32_t)rpos + 1 && a[rpos] < d->bound && d->def[a[rpos]] < 0) d->def[a[rpos]] = (int32_t)i;
        if ((op == 65 || op == 66) && c >= 4 && a[2] < d->bound) d->achain[a[2]] = 1;   // only Function / Private ones matter (sc checked at the load)
        if (cur >= 0) {   // edges out of this block
            if (op == 249 && c >= 2) d->e[esw++] = (vkds_edge){a[0], curl, 0, 0};
            if (op == 250 && c >= 4) {
                if (a[1] == a[2]) d->e[esw++] = (vkds_edge){a[1], curl, 0, 0};
                else { d->e[esw++] = (vkds_edge){a[1], curl, a[0], 1}; d->e[esw++] = (vkds_edge){a[2], curl, a[0], 0}; }
            }
            if (op == 251 && c >= 3) {   // OpSwitch: no condition kept
                vkds_edge *t = (vkds_edge *)realloc(d->e, (esw + c + cap * 2 + 1) * sizeof *t); if (!t) { if (why) snprintf(why, whyn, "out of memory"); goto out; } d->e = t;
                d->e[esw++] = (vkds_edge){a[1], curl, 0, 0};
                for (uint32_t k = 3; k < c - 1; k += 2) d->e[esw++] = (vkds_edge){a[k], curl, 0, 0};
            }
        }
    }
    d->ne = esw;
    // edges by target block; an edge to a label of no block is dropped
    d->pred_off = (uint32_t *)calloc(d->nblk + 2, sizeof *d->pred_off); d->pred_idx = (uint32_t *)malloc((d->ne + 1) * sizeof *d->pred_idx);
    d->must = (vkds_facts *)calloc(d->nblk + 1, sizeof *d->must); d->must_set = (uint8_t *)calloc(d->nblk + 1, 1);
    if (!d->pred_off || !d->pred_idx || !d->must || !d->must_set) { if (why) snprintf(why, whyn, "out of memory"); goto out; }
    for (uint32_t k = 0; k < d->ne; k++) {
        if (d->e[k].to >= d->bound || d->label_blk[d->e[k].to] < 0 || d->e[k].from >= d->bound || d->label_blk[d->e[k].from] < 0) { d->e[k].to = UINT32_MAX; continue; }
        d->pred_off[d->label_blk[d->e[k].to] + 1]++;
    }
    for (uint32_t b = 0; b < d->nblk; b++) d->pred_off[b + 1] += d->pred_off[b];
    {   uint32_t *fill = (uint32_t *)calloc(d->nblk + 1, sizeof *fill); if (!fill) { if (why) snprintf(why, whyn, "out of memory"); goto out; }
        for (uint32_t k = 0; k < d->ne; k++) if (d->e[k].to != UINT32_MAX) { uint32_t b = (uint32_t)d->label_blk[d->e[k].to]; d->pred_idx[d->pred_off[b] + fill[b]++] = k; }
        free(fill); }
    // loops: a block that reaches an earlier block of its function by an edge (a back edge, SPIR-V lists a block before the blocks it dominates), and every block
    // between them that reaches the back edge's source without leaving through the header, is in a loop: what they define can change per iteration
    {   uint8_t *inl = (uint8_t *)calloc(d->nblk + 1, 1); uint32_t *st = (uint32_t *)malloc((d->nblk + 1) * sizeof *st);
        if (!inl || !st) { free(inl); free(st); if (why) snprintf(why, whyn, "out of memory"); goto out; }
        for (uint32_t k = 0; k < d->ne; k++) {
            if (d->e[k].to == UINT32_MAX) continue;
            uint32_t h = (uint32_t)d->label_blk[d->e[k].to], s = (uint32_t)d->label_blk[d->e[k].from];
            if (h > s) continue;   // a forward edge
            uint8_t *mark = (uint8_t *)calloc(d->nblk + 1, 1); if (!mark) { free(inl); free(st); if (why) snprintf(why, whyn, "out of memory"); goto out; }
            uint32_t n = 0; mark[h] = 1; inl[h] = 1; if (!mark[s]) { mark[s] = 1; st[n++] = s; }
            while (n) { uint32_t b = st[--n]; inl[b] = 1;
                for (uint32_t q = d->pred_off[b]; q < d->pred_off[b + 1]; q++) { uint32_t pb = (uint32_t)d->label_blk[d->e[d->pred_idx[q]].from]; if (!mark[pb]) { mark[pb] = 1; st[n++] = pb; } } }
            free(mark);
        }
        for (uint32_t i = 0; i < d->nins; i++) if (d->blk_of[i] >= 0 && inl[d->blk_of[i]]) {
            uint32_t op = vkds_op(d, i), c = vkds_wc(d, i); const uint32_t *a = vkds_a(d, i);
            if (c >= 3 && a[1] < d->bound && d->def[a[1]] == (int32_t)i) d->variant[a[1]] = 1;
            (void)op;
        }
        free(inl); free(st); }
    // conditions true on every path into each block (forward, meet over the edges in)
    for (uint32_t b = 0; b < d->nblk; b++) if (d->pred_off[b] == d->pred_off[b + 1]) d->must_set[b] = 1;
    for (int it = 0, changed = 1; changed && it < 64; it++) {
        changed = 0;
        for (uint32_t b = 0; b < d->nblk; b++) {
            if (d->pred_off[b] == d->pred_off[b + 1]) continue;
            vkds_facts acc = {0}; int have = 0;
            for (uint32_t q = d->pred_off[b]; q < d->pred_off[b + 1]; q++) {
                const vkds_edge *e = &d->e[d->pred_idx[q]]; uint32_t pb = (uint32_t)d->label_blk[e->from];
                if (!d->must_set[pb]) continue;
                vkds_facts f = d->must[pb]; uint32_t ef = vkds_edge_fact(d, e); if (ef) f = vkds_add(f, ef);
                acc = have ? vkds_meet(&acc, &f) : f; have = 1;
            }
            if (have && (!d->must_set[b] || !vkds_eq(&acc, &d->must[b]))) { d->must[b] = acc; d->must_set[b] = 1; changed = 1; }
        }
    }
    // the variables: c2 and the arrays
    for (uint32_t id = 0; id < d->bound; id++) if (d->sc[id] && d->set[id] <= 0 && d->bind[id] >= 0 && c2_binding >= 0 && d->bind[id] == c2_binding) d->c2 = id;
    r = 1;
    for (uint32_t i = 0; i < d->nins && !d->fail; i++) {
        uint32_t op = vkds_op(d, i); if (op != 65 && op != 66) continue;
        const uint32_t *a = vkds_a(d, i); uint32_t base = a[2], c = vkds_wc(d, i);
        if (base >= d->bound || !d->sc[base] || d->set[base] > 0 || d->bind[base] < 0) continue;
        int hit = 0; for (int k = 0; k < ndyn; k++) hit |= (uint32_t)d->bind[base] == dyn[k];
        if (!hit) continue;
        if (sites) (*sites)++;
        vkds_facts F = d->blk_of[i] >= 0 && d->must_set[d->blk_of[i]] ? d->must[d->blk_of[i]] : (vkds_facts){0};
        for (uint32_t k = 3; k < c - 1; k++) if (!vkds_src(d, a[k], F, 0)) { r = 0; break; }
    }
    if (d->fail) r = 0;
    if (why && whyn && r == 0) snprintf(why, whyn, "%.150s", d->why[0] ? d->why : "not proven");
    if (offs && noffs) { memcpy(offs, d->offs, (size_t)d->noffs * sizeof *offs); *noffs = d->noffs; }
out:
    vkds_free(d);
    return r;
}
#endif
