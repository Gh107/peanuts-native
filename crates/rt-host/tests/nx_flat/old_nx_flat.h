// The flat index of nx_direct.c and its lookup before they moved to Rust, as they were; nx_err only keeps the message. For compare.c.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nx_internal.h"
#include "nximport.h"
struct NxRomfs { uint64_t n; NxRomfsEnt *e; uint64_t *offs; char *names; uint64_t pool_size; };
static const char *old_err = "";
#define nx_err(m) ((void)(old_err = (m)))

static int count_nx_tree(const NxNode *d, uint64_t *n, uint64_t *names, uint64_t *dirs) {
    ++*dirs;
    for (int i = 0; i < d->nkids; i++) {
        const NxNode *k = d->kids[i];
        size_t l = strlen(k->name);
        if (!l || l > 0x300 || memchr(k->name, '/', l) || !strcmp(k->name, ".") || !strcmp(k->name, "..")) return -1;
        ++*n;
        *names += l;
        if (k->is_dir && count_nx_tree(k, n, names, dirs)) return -1;
    }
    return 0;
}

static int build_flat_index(NxRomfs *r, const NxNode *root) {
    uint64_t n = 1, names = 0, dirs = 0;
    if (count_nx_tree(root, &n, &names, &dirs)) { nx_err("RomFS contains an invalid entry name"); return -1; }
    if (n > UINT32_MAX || names > UINT32_MAX) { nx_err("RomFS has too many entries"); return -1; }
    const NxNode **queue = malloc(sizeof *queue * (size_t)dirs);
    uint64_t *ent_of = malloc(sizeof *ent_of * (size_t)dirs);
    r->e = calloc((size_t)n, sizeof *r->e);
    r->offs = calloc((size_t)n, sizeof *r->offs);
    r->names = malloc((size_t)(names ? names : 1));
    if (!queue || !ent_of || !r->e || !r->offs || !r->names) {
        free(queue); free(ent_of); nx_err("out of memory"); return -1;
    }
    r->n = n;
    r->pool_size = names;
    r->e[0].is_dir = 1;
    uint64_t at = 0, k = 1, qh = 0, qt = 0;
    queue[qt] = root; ent_of[qt++] = 0;
    while (qh < qt) {
        const NxNode *d = queue[qh];
        uint64_t me = ent_of[qh++];
        r->e[me].first = k;
        r->e[me].size = (uint64_t)d->nkids;
        for (int j = 0; j < d->nkids; j++, k++) {
            const NxNode *c = d->kids[j];
            size_t nl = strlen(c->name);
            NxRomfsEnt *x = &r->e[k];
            x->name_off = (uint32_t)at;
            x->name_len = (uint16_t)nl;
            memcpy(r->names + at, c->name, nl);
            at += nl;
            if (c->is_dir) {
                x->is_dir = 1;
                queue[qt] = c; ent_of[qt++] = k;
            } else {
                x->is_dir = 0;
                x->size = c->size;
                r->offs[k] = c->off;
            }
        }
    }
    free(queue);
    free(ent_of);
    return 0;
}

static int64_t old_find(const NxRomfs *r, const char *rel_path) {
    if (!r || !r->n) return -1;
    if (!rel_path) return 0;
    uint64_t k = 0;
    const char *p = rel_path;
    while (*p) {
        while (*p == '/' || *p == '\\') p++;
        if (!*p) break;
        const char *end = p;
        while (*end && *end != '/' && *end != '\\') end++;
        size_t len = (size_t)(end - p);
        if (!(len == 1 && p[0] == '.')) {
            if (!r->e[k].is_dir) return -1;
            uint64_t lo = r->e[k].first, hi = lo + r->e[k].size;
            int found = 0;
            while (lo < hi) {
                uint64_t mid = lo + (hi - lo) / 2;
                const NxRomfsEnt *x = &r->e[mid];
                int c = memcmp(r->names + x->name_off, p, x->name_len < len ? x->name_len : len);
                if (!c) c = (x->name_len > len) - (x->name_len < len);
                if (!c) { k = mid; found = 1; break; }
                if (c < 0) lo = mid + 1; else hi = mid;
            }
            if (!found) return -1;
        }
        p = end;
    }
    return (int64_t)k;
}
#undef nx_err
