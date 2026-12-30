// SPDX-License-Identifier: GPL-3.0-only
// The pieces of cmd_memory.rs (`Pieces`) for the old nvn_cmdmem.c, which had none: generate.py `lending` puts them in before hostseg_take. Written plainly, one array
// that every call goes through. A list with a record of its own and at most 4 KB in guest memory goes on in 1 KB, given back with the list's guest bytes.
enum { PIECE = 1 << 10, SHORT_LIST = 4 << 10, MOST_PIECES = 1 << 20 };
typedef struct {
    uint8_t *mem;
    int busy;
    uintptr_t lo, hi;
} piece_t;
static piece_t g_piece[MOST_PIECES];
static int g_npiece;
static int g_free_piece[MOST_PIECES];   // the one given back last is taken first
static int g_nfree_piece;

// The guest bytes of the list that writes in a piece; those of its last list too once it was given back, as with a segment
static int piece_origin(const cmd_t *o, uintptr_t *lo, uintptr_t *hi) {
    for (int i = 0; i < g_npiece; i++) {
        if (g_piece[i].hi && o->end == g_piece[i].mem + PIECE && o->cur >= g_piece[i].mem) {
            *lo = g_piece[i].lo;
            *hi = g_piece[i].hi;
            return 1;
        }
    }
    return 0;
}

static void piece_range(const cmd_t *o, uintptr_t *lo, uintptr_t *hi) {
    uintptr_t cur = (uintptr_t)o->cur;
    for (int i = 0; i < g_nhostseg; i++) {
        if (o->cur >= g_hostseg[i].mem && o->end == g_hostseg[i].mem + g_hostseg[i].n) {
            *lo = g_hostseg[i].org_lo;
            *hi = g_hostseg[i].org_hi;
            return;
        }
    }
    if (piece_origin(o, lo, hi)) return;
    *lo = o->begin && (uintptr_t)o->begin <= cur ? (uintptr_t)o->begin : cur;
    if (cur - *lo > o->used) *lo = cur - o->used;
    *hi = cur + 16;
}

static uint8_t *piece_take(const cmd_t *o, size_t need) {   // NULL: the list takes a segment
    uintptr_t lo, hi;
    if (o->recording != 1 || need + 16 > PIECE) return NULL;
    piece_range(o, &lo, &hi);
    if (!lo || hi - lo > SHORT_LIST) return NULL;
    if (!g_nfree_piece) {
        uint8_t *chunk = g_hostseg_bytes + HOSTSEG_SZ <= HOSTSEG_CAP ? malloc(HOSTSEG_SZ) : NULL;
        if (!chunk) return NULL;
        g_hostseg_bytes += HOSTSEG_SZ;
        for (int i = HOSTSEG_SZ / PIECE - 1; i >= 0; i--) {
            g_piece[g_npiece].mem = chunk + i * PIECE;
            g_free_piece[g_nfree_piece++] = g_npiece++;
        }
    }
    piece_t *p = &g_piece[g_free_piece[--g_nfree_piece]];
    p->busy = 1;
    p->lo = lo;
    p->hi = hi;
    static int once;
    if (!once++) LOG("[nvn] command memory: a short list outgrew the game's memory by %zu bytes, the host lends pieces of %d bytes for such lists (logged once)", need, PIECE);
    return p->mem;
}

// The game gives out [lo, hi). In the order of the lists' guest bytes, then of the pieces: it decides which piece the next list gets
static void piece_release(uintptr_t lo, uintptr_t hi) {
    for (;;) {
        int first = -1;
        for (int i = 0; i < g_npiece; i++) {
            const piece_t *p = &g_piece[i];
            if (!p->busy || p->hi <= lo || p->lo >= hi) continue;
            if (first < 0 || p->lo < g_piece[first].lo || (p->lo == g_piece[first].lo && p->mem < g_piece[first].mem)) first = i;
        }
        if (first < 0) return;
        g_piece[first].busy = 0;
        g_free_piece[g_nfree_piece++] = first;
    }
}
