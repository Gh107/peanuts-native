// Random trees through the C before (old_nx_flat.h) and nx_flat.rs: the same index or the same refusal, and the same entry for random paths. Fails too when
// a state it is there for was never reached. tests/test_nx_flat_old_c.py builds and runs it.
#include "old_nx_flat.h"
typedef struct { uint64_t a, b; uint32_t name; uint16_t len; uint8_t kind, flags; } TestImageEntry;
typedef struct { uint64_t dm, dms, fm, fms, data, end; } Layout;
typedef struct { void *entries; uint64_t *offsets; char *names; uint64_t count, bytes; } Index;
const char *nx_table_layout(const uint8_t *header, uint64_t start, uint64_t end, Layout *layout);
const char *nx_table_index(const Layout *layout, const uint8_t *dm, const uint8_t *fm, _Bool host, Index *out);
int64_t nx_flat_find(const NxRomfsEnt *e, uint64_t entries, const char *names, uint64_t names_len, const char *path);

enum { SAME_INDEX, ROOT_ONLY, EMPTY_DIR, LONGEST_NAME, BAD_NAME, TOO_MANY, FOUND_FILE, FOUND_DIR, FOUND_ROOT, NOT_FOUND, THROUGH_FILE, STATES };
static const char *const state_name[STATES] = { "same index", "root only", "empty directory", "longest name", "bad name", "too many", "file found", "directory found",
                                                "root found", "not found", "through a file" };
static long seen[STATES];
static uint64_t rng = 0x9E3779B97F4A7C15ull;
static uint64_t below(uint64_t n) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng * 0x2545F4914F6CDD1Dull % n; }
#define SAME(c) do { if (!(c)) { printf("line %d: %s, round %d\n", __LINE__, #c, round); exit(1); } } while (0)

static int name_cmp(const char *a, const char *b) { return strcmp(a, b); }   // unsigned bytes, a shorter prefix first: nx_nca.c's order
static NxNode *node(int is_dir) {
    static const char set[] = "aab.-\\\x01\x7f\x80\xff";
    char nm[0x400];
    size_t l = below(200) ? 1 + below(below(4) ? 3 : 12) : 0x2FE + below(3);
    for (size_t i = 0; i < l; i++) nm[i] = set[below(sizeof set - 1)];
    nm[l] = 0;
    if (!strcmp(nm, ".") || !strcmp(nm, "..")) nm[0] = 'c';
    if (!below(150)) {
        static const char *const bad[] = { "", ".", "..", "/", "a/b", "ab/" };
        uint64_t k = below(7);
        if (k < 6) strcpy(nm, bad[k]);
        else { memset(nm, 'n', 0x301); nm[0x301] = 0; }
    }
    NxNode *n = calloc(1, sizeof *n);
    n->name = malloc(strlen(nm) + 1);
    strcpy(n->name, nm);
    n->is_dir = is_dir;
    n->size = is_dir ? 0 : rng >> below(64);
    n->off = is_dir ? 0 : (rng * 3) & INT64_MAX;
    n->size &= INT64_MAX;
    return n;
}
static void node_free(NxNode *n) {
    for (int i = 0; i < n->nkids; i++) node_free(n->kids[i]);
    free(n->kids);
    free(n->name);
    free(n);
}
static void grow(NxNode *d, int depth) {
    int want = (int)(below(12) ? below(9) : below(90));
    for (int t = 0; t < want; t++) {
        NxNode *k = node(depth < 5 && below(4) == 0);
        int at = 0;
        while (at < d->nkids && name_cmp(d->kids[at]->name, k->name) < 0) at++;
        if (at < d->nkids && !name_cmp(d->kids[at]->name, k->name)) { node_free(k); continue; }
        d->kids = realloc(d->kids, sizeof *d->kids * (size_t)(d->nkids + 1));
        memmove(d->kids + at + 1, d->kids + at, sizeof *d->kids * (size_t)(d->nkids - at));
        d->kids[at] = k;
        d->nkids++;
        if (strlen(k->name) == 0x300) seen[LONGEST_NAME]++;
        if (k->is_dir) grow(k, depth + 1);
        if (k->is_dir && !k->nkids) seen[EMPTY_DIR]++;
    }
}
// a path of the tree, or one near it: other separators, "." between, a byte changed, a name after a file
static char *some_path(const NxNode *d) {
    static const char *const sep[] = { "/", "/", "/", "\\", "//", "/./", "\\.\\/" };
    size_t l = 0, cap = 0x4000;
    char *p = malloc(cap);
    if (!below(4)) l += (size_t)snprintf(p, cap, "%s", sep[below(7)]);
    while (d->nkids && below(9)) {
        d = d->kids[below((uint64_t)d->nkids)];
        l += (size_t)snprintf(p + l, cap - l, "%s%s", d->name, below(9) ? sep[below(7)] : "");
    }
    while (l && below(4) && (p[l - 1] == '/' || p[l - 1] == '\\')) l--;
    if (!below(5)) l += (size_t)snprintf(p + l, cap - l, "%s", below(2) ? "/a" : "b");
    p[l] = 0;
    if (l && !below(5)) p[below(l)] = "a./\\\xff"[below(5)];
    return realloc(p, strlen(p) + 1);
}
// Serialize sibling lists in reverse order, mixing directories and files
// in the expected sorted output. The old builder consumes the tree as is.
typedef struct { uint8_t *p; uint32_t len, cap; } Buffer;
static void put(Buffer *b, uint32_t pos, uint32_t value) { memcpy(b->p + pos, &value, 4); }
static uint32_t encode(Buffer *dm, Buffer *fm, const NxNode *node, uint32_t next, int root) {
    Buffer *b = node->is_dir ? dm : fm;
    uint32_t at = b->len, header = node->is_dir ? 24 : 32;
    uint32_t len = root ? 0 : (uint32_t)strlen(node->name);
    b->len += header + ((len + 3) & ~3u);
    if (b->len > b->cap) {
        b->cap = b->len * 2;
        b->p = realloc(b->p, b->cap);
        if (!b->p) abort();
    }
    memset(b->p + at, 0, header);
    put(b, at + 4, next);
    put(b, at + header - 4, len);
    memcpy(b->p + at + header, node->name, len);
    if (node->is_dir) {
        uint32_t d = UINT32_MAX, f = UINT32_MAX;
        for (int j = 0; j < node->nkids; j++) {
            const NxNode *k = node->kids[j];
            uint32_t *head = k->is_dir ? &d : &f;
            *head = encode(dm, fm, k, *head, 0);
        }
        put(b, at + 8, d);
        put(b, at + 12, f);
    } else {
        memcpy(b->p + at + 8, &node->off, 8);
        memcpy(b->p + at + 16, &node->size, 8);
    }
    return at;
}

static void compare(int round, const NxNode *root, int paths) {
    NxRomfs a;
    memset(&a, 0, sizeof a);
    int was = build_flat_index(&a, root);
    Buffer dm = {0}, fm = {0};
    encode(&dm, &fm, root, UINT32_MAX, 1);
    Layout l = { .dms = dm.len, .fms = fm.len, .end = UINT64_MAX };
    Index prepare, host;
    const char *err = nx_table_index(&l, dm.p, fm.p ? fm.p : dm.p, 0, &prepare);
    SAME(!!was == !!err);
    if (was) {
        SAME(strstr(err, "invalid") && strstr(old_err, "invalid"));
        seen[BAD_NAME]++;
        free(dm.p); free(fm.p);
        return;
    }
    SAME(!nx_table_index(&l, dm.p, fm.p ? fm.p : dm.p, 1, &host));
    free(dm.p); free(fm.p);
    uint64_t n = a.n, names = a.pool_size;
    SAME(prepare.count == n && host.count == n && prepare.bytes == names && host.bytes == names);
    NxRomfsEnt *e = prepare.entries;
    uint64_t *offs = prepare.offsets;
    char *pool = prepare.names;
    TestImageEntry *image = host.entries;
    SAME(!memcmp(a.e, e, n * sizeof *e) && !memcmp(a.offs, offs, n * sizeof *offs));
    SAME(!memcmp(a.names, pool, names) && !memcmp(a.names, host.names, names));
    for (uint64_t i = 0; i < n; i++) {
        SAME(image[i].a == (e[i].is_dir ? e[i].first : offs[i]) && image[i].b == e[i].size);
        SAME(image[i].name == e[i].name_off && image[i].len == e[i].name_len);
        SAME(image[i].kind == !e[i].is_dir && image[i].flags == (e[i].is_dir ? 0 : 8));
    }
    free(image);
    seen[n == 1 ? ROOT_ONLY : SAME_INDEX]++;
    for (int i = 0; i < paths; i++) {
        char *p = some_path(root);
        int64_t x = old_find(&a, p), y = nx_flat_find(e, n, pool, names, p);
        SAME(x == y);
        seen[x < 0 ? NOT_FOUND : x == 0 ? FOUND_ROOT : e[x].is_dir ? FOUND_DIR : FOUND_FILE]++;
        char *cut = strrchr(p, '/');
        if (x < 0 && cut && cut[1] && strcmp(cut, "/.")) {
            *cut = 0;
            int64_t up = old_find(&a, p);
            if (up > 0 && !e[up].is_dir) seen[THROUGH_FILE]++;
        }
        free(p);
    }
    free(e);
    free(a.e); free(a.offs); free(a.names);
}

int main(int argc, char **argv) {
    int rounds = argc > 1 ? atoi(argv[1]) : 3000;
    for (int round = 0; round < rounds; round++) {
        NxNode *root = node(1);   // the root's own name is not looked at
        grow(root, 0);
        compare(round, root, 60);
        node_free(root);
    }
    // An oversized metadata table is refused before allocation.
    uint64_t h[10] = { 80, 0, 0, 0, 1ull << 32 };
    Layout l;
    const char *err = nx_table_layout((const uint8_t *)h, 0, UINT64_MAX, &l);
    if (err && strstr(err, "too large")) seen[TOO_MANY]++;
    int missing = 0;
    for (int i = 0; i < STATES; i++) {
        printf("%s%s %ld", i ? ", " : "", state_name[i], seen[i]);
        missing |= seen[i] < (i == TOO_MANY ? 1 : 10);
    }
    printf("\n%s\n", missing ? "a state was hardly reached" : "the same");
    return missing;
}
