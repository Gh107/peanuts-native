// Random trees through the C before (old_nx_flat.h) and nx_flat.rs: the same index or the same refusal, and the same entry for random paths. Fails too when
// a state it is there for was never reached. tests/test_nx_flat_old_c.py builds and runs it.
#include "old_nx_flat.h"
int nx_flat_count(const NxNode *root, uint64_t *entries, uint64_t *names, uint64_t *dirs);
_Bool nx_flat_fill(const NxNode *root, const NxNode **queue, uint64_t dirs, NxRomfsEnt *e, uint64_t *offs, uint64_t entries, char *names, uint64_t names_len);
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
    n->off = is_dir ? 0 : rng * 3;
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
static void compare(int round, const NxNode *root, int paths) {
    NxRomfs a;
    memset(&a, 0, sizeof a);
    uint64_t n = 0, names = 0, dirs = 0;
    int was = build_flat_index(&a, root), now = nx_flat_count(root, &n, &names, &dirs);
    SAME(!was == !now);
    if (was) {
        SAME(now == (strstr(old_err, "invalid") ? -1 : -2));
        seen[now == -1 ? BAD_NAME : TOO_MANY]++;
        return;
    }
    uint64_t had = 0;
    for (uint64_t i = 0; i < a.n; i++) had += a.e[i].is_dir;
    SAME(a.n == n && a.pool_size == names && had == dirs);
    const NxNode **queue = calloc(dirs, sizeof *queue);
    NxRomfsEnt *e = calloc(n, sizeof *e);
    uint64_t *offs = calloc(n, sizeof *offs);
    char *pool = calloc(names ? names : 1, 1);
    SAME(nx_flat_fill(root, queue, dirs, e, offs, n, pool, names));
    SAME(!memcmp(a.e, e, n * sizeof *e) && !memcmp(a.offs, offs, n * sizeof *offs) && !memcmp(a.names, pool, names));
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
    free(queue); free(e); free(offs); free(pool);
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
    // 4 GiB of names, one file many times over: counted, never filled
    NxNode file = { .name = malloc(0x301) }, many = { .name = "", .is_dir = 1, .nkids = (int)(UINT32_MAX / 0x300 + 1) };
    memset(file.name, 'n', 0x300);
    file.name[0x300] = 0;
    many.kids = malloc(sizeof *many.kids * (size_t)many.nkids);
    for (int i = 0; i < many.nkids; i++) many.kids[i] = &file;
    compare(rounds, &many, 0);
    free(many.kids);
    free(file.name);
    int missing = 0;
    for (int i = 0; i < STATES; i++) {
        printf("%s%s %ld", i ? ", " : "", state_name[i], seen[i]);
        missing |= seen[i] < (i == TOO_MANY ? 1 : 10);
    }
    printf("\n%s\n", missing ? "a state was hardly reached" : "the same");
    return missing;
}
