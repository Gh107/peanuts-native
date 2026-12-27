// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/audren_service.rs against the C service it was ported from (old_audren_service.h): the same random requests to both, one after the other, and after each
// run the same results, answers, log lines, blocks of sound and calls to the host. The render threads run for real; the output holds one inside append while the requests change
// what it renders, so every block is the same in both. Outputs give blocks back at once, late, never, or refuse them. Built and run by tests/test_audren_old_c.py.
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include "pn_horizon.h"

enum { OUTS = 64, TRACE = 1 << 20, MODES = 4 };
enum { AT_ONCE, LATE, NEVER, REFUSED };   // how an output hands its blocks back
typedef struct { void *ptr; uint64_t cap, size; } block;
typedef struct { _Atomic int count, limit, closed; int started, mode; block *held[8]; uint64_t sum[8]; int nheld; } output;
static output outs[OUTS];
static _Atomic int nouts, signals, waits;
static int objects, sessions, events, next_mode;
static long failed;
#define CHECK(c, ...) do { if (!(c) && failed++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static uint64_t hash(uint64_t h, const void *p, size_t n) { for (size_t i = 0; i < n; i++) h = (h ^ ((const uint8_t *)p)[i]) * 1099511628211ull; return h; }
static uint64_t sum(const block *b) { return hash(hash(7, &b->size, 8), b->ptr, b->size); }
static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
static void nap(void) { nanosleep(&(struct timespec){0, 200000}, NULL); }

// ---- the host ----
static char trace[2][TRACE], *tr;   // each side's results, answers and blocks
static size_t used;
#define TRACED(...) (used += (size_t)snprintf(tr + used, TRACE - used, __VA_ARGS__))
static uint64_t block_sum[OUTS][256];
static void *guest_sym(const char *name) { (void)name; return NULL; }
static uint32_t sf_new_object(int32_t slot) { (void)slot; return (uint32_t)(2 + objects++); }
static uint32_t sf_new_session(const char *name, PnSfServe serve) { (void)serve; TRACED("session %s\n", name); return (uint32_t)(0x100 + sessions++); }
static int32_t sf_session_slot(uint32_t h) { return (int32_t)h - 0x100 + 10; }
static uint32_t hle_new_event(uint32_t *w) { events++; *w = 0x2000u + (uint32_t)events; return 0x1000u + (uint32_t)events; }
static uint32_t hle_dup_readable_handle(uint32_t h) { return h % 3 ? h + 0x5000 : 0; }
static int32_t hle_signal_event_handle(uint32_t w) { (void)w; atomic_fetch_add(&signals, 1); return 1; }
static void *dm_pcmout_open(int32_t ch) { CHECK(ch == 2, "%d channels", ch); output *o = &outs[atomic_load(&nouts)]; o->mode = next_mode; atomic_fetch_add(&nouts, 1); return o; }
static void dm_pcmout_start(void *k) { ((output *)k)->started = 1; }
static int32_t dm_pcmout_append(void *k, void *b) {
    output *o = k; block *p = b; int n = atomic_load(&o->count);
    CHECK(o->started && p->cap == PN_AUDREN_SVC_FRAME * 4 && p->size <= p->cap, "a block of %llu bytes", (unsigned long long)p->size);
    if (n < 256) block_sum[o - outs][n] = sum(p);
    if (o->mode != REFUSED) { CHECK(o->nheld < 8, "more than 8 blocks"); o->sum[o->nheld] = sum(p); o->held[o->nheld++] = p; }
    atomic_store(&o->count, n + 1);
    while (n + 1 >= atomic_load(&o->limit)) nap();
    return o->mode != REFUSED;
}
static void *dm_pcmout_released(void *k) {
    output *o = k;
    if (!o->nheld || o->mode == NEVER || (o->mode == LATE && !(atomic_load(&waits) & 1))) return NULL;
    block *b = o->held[0];
    CHECK(sum(b) == o->sum[0], "a block changed before the output gave it back");
    memmove(o->held, o->held + 1, 7 * sizeof *o->held); memmove(o->sum, o->sum + 1, 7 * sizeof *o->sum); o->nheld--;
    return b;
}
static void dm_pcmout_wait(void *k, int32_t ms) { (void)k; CHECK(ms == 10, "a wait of %d ms", ms); atomic_fetch_add(&waits, 1); nap(); }
static void dm_pcmout_close(void *k) { output *o = k; for (int i = 0; i < o->nheld; i++) CHECK(sum(o->held[i]) == o->sum[i], "a held block changed"); atomic_fetch_add(&o->closed, 1); }
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
#include "old_audren_service.h"

static const PnAudrenSvcHost host = {guest_sym, sf_new_object, sf_new_session, sf_session_slot, hle_new_event, hle_dup_readable_handle, hle_signal_event_handle,
    dm_pcmout_open, dm_pcmout_start, dm_pcmout_append, dm_pcmout_released, dm_pcmout_wait, dm_pcmout_close};

// ---- the client ----
static uint64_t rs;
static unsigned rnd(unsigned n) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (unsigned)(rs >> 7) % n; }
static PnSfServe serve;
static int16_t wave[3000];
enum { HEAD = 0x40, RES = 0x70, VOICE = 0x170, MIX = 0x930, SINK = 0x140, IN = HEAD + RES + VOICE + MIX + SINK, ANSWER = 0x40 + 0x10 + 0x20 + 0x10 + 0xb0 };
static uint8_t in[IN], out[0x400];
#define PUT(at, type, v) do { type v_ = (v); memcpy(in + (at), &v_, sizeof v_); } while (0)
static void update_input(void) {   // a looping voice through resource 0 into the final mix, which a device sink plays
    memset(in, 0, sizeof in);
    int r = HEAD, v = r + RES, m = v + VOICE, s = m + MIX;
    PUT(0, uint32_t, rnd(8) ? 0x32564552 : 0x5645); PUT(0xc, uint32_t, VOICE); PUT(0x10, uint32_t, RES); PUT(0x18, uint32_t, MIX); PUT(0x1c, uint32_t, SINK);
    if (!rnd(12)) PUT(4, uint32_t, 0x1000);   // a header that asks for more than there is
    PUT(r + 4, float, 0.25f + (float)rnd(4) / 4); PUT(r + 0x64, uint8_t, 1);
    PUT(v + 9, uint8_t, 1); PUT(v + 11, uint8_t, rnd(6) ? 2 : 5); PUT(v + 0xc, uint32_t, 24000 + 8000 * rnd(4)); PUT(v + 0x18, uint32_t, 1);
    PUT(v + 0x1c, float, 1); PUT(v + 0x20, float, 1); PUT(v + 0x60, uint64_t, (uintptr_t)wave); PUT(v + 0x68, uint64_t, sizeof wave);
    PUT(v + 0x74, int32_t, 1000 + (int)rnd(500)); PUT(v + 0x78, uint8_t, 1);
    PUT(m, float, 1); PUT(m + 8, uint32_t, 2); PUT(m + 0xc, uint8_t, 1); PUT(m + 0x924, int32_t, -1);
    PUT(s, uint8_t, 1); PUT(s + 1, uint8_t, 1); PUT(s + 0x120, uint32_t, 2); PUT(s + 0x125, uint8_t, 1);
}
static uint32_t ask(sf_req *q) {
    memset(out, 0xa5, sizeof out);
    uint32_t r = serve(q);
    TRACED("%x/%x cmd %x: %x, %zu bytes %llx, copy %x move %x child %x, output %llx\n", (unsigned)q->slot, q->obj, q->cmd, r, q->nout, (unsigned long long)hash(7, q->out, sizeof q->out), q->copy,
           q->move, q->child, (unsigned long long)hash(7, out, sizeof out));
    return r;
}
typedef struct { int slot, domain; unsigned obj; int out, on; } client;   // out: its output, -1 for a device object
static client list[8];
static int nlist;
static void wait_blocks(int o, int n) { while (atomic_load(&outs[o].count) < n) nap(); }
static sf_req to(const client *c, uint32_t cmd) { return (sf_req){.name = "audren", .slot = c->slot, .domain = c->domain, .obj = c->obj, .cmd = cmd}; }
static void stop(client *c) {   // Stop while the thread stands in append, then let it go: it renders nothing more
    sf_req q = to(c, 6); ask(&q);
    if (c->on) atomic_store(&outs[c->out].limit, 1 << 30);
    for (int blocks = -1; c->on && atomic_load(&signals) != blocks; nap()) {   // the signal comes last; the other started threads stand in append, before theirs
        blocks = 0; for (int i = 0; i < atomic_load(&nouts); i++) blocks += atomic_load(&outs[i].count);
        for (int i = 0; i < nlist; i++) blocks -= list[i].on && list[i].out != c->out;
    }
    c->on = 0;
}
static void end(int i) {
    client c = list[i];
    if (c.on) stop(&c);
    sf_req q = to(&c, SF_CLOSE); ask(&q);
    if (c.out >= 0) CHECK(atomic_load(&outs[c.out].closed) == 1, "its output is not closed");
    list[i] = list[--nlist];
}
static void run(uint64_t seed) {
    rs = seed; nlist = 0; used = 0; objects = sessions = events = 0; atomic_store(&signals, 0); atomic_store(&nouts, 0); memset(outs, 0, sizeof outs); memset(block_sum, 0, sizeof block_sum);
    for (int step = 0; step < 90; step++) {
        int32_t par[32]; for (int i = 0; i < 32; i++) par[i] = (int32_t)rnd(100) - 10;
        par[0] = (const int32_t[]){48000, 32000, 0, 48000}[rnd(4)]; par[1] = (const int32_t[]){240, 160, -1, 240}[rnd(4)]; par[4] = (const int32_t[]){1, 0, 2000, -5}[rnd(4)];
        client *c = nlist ? &list[rnd((unsigned)nlist)] : NULL;
        unsigned what = rnd(12);
        client manager = {.slot = 1 + (int)rnd(2), .obj = 0}; manager.domain = manager.slot == 2; manager.obj = (unsigned)manager.domain;
        if (what < 2 || !c) {   // the manager: open, the device object, the rest
            unsigned cmd = (const unsigned[]){0, 0, 0, 1, 2, 7}[rnd(6)];
            sf_req q = to(&manager, cmd); q.in = (const uint8_t *)par; q.nin = (const size_t[]){0x34, 0x80, 0x20, 0x1f}[rnd(4)];
            int opens = atomic_load(&nouts); next_mode = (int)rnd(MODES); atomic_store(&outs[opens].limit, 1 << 30);
            int room = nlist < 8;
            uint32_t r = ask(&q);
            CHECK(room || cmd == 1 || cmd > 2 || cmd == 2 || r == RES_FAIL, "a ninth object");
            if (r == RES_OK && cmd == 0) while (atomic_load(&nouts) == opens) nap();
            if (r == RES_OK && room && (cmd == 0 || cmd == 2)) list[nlist++] = (client){manager.domain ? 2 : sf_session_slot(q.move), manager.domain, q.child, cmd ? -1 : opens, 0};
        } else if (what < 6) {   // an update, now and then without its buffers or with too little room
            update_input();
            sf_req q = to(c, 4);
            sf_buf i = {rnd(15) ? (uintptr_t)in : 0, rnd(15) ? sizeof in : 0x3f}, o = {rnd(15) ? (uintptr_t)out : 0, (const uint64_t[]){sizeof out, ANSWER, ANSWER - 1, 0x40, 0}[rnd(5) * rnd(2)]};
            if (rnd(2)) { q.a[0] = i; q.na = 1; } else { q.x[0] = i; q.nx = 1; }
            if (rnd(2)) { q.b[0] = o; q.nb = 1; } else { q.c[0] = o; q.nc = 1; }
            if (c->on) stop(c);
            ask(&q);
        } else if (what < 8 && c->out >= 0 && !c->on) {   // Start, and some blocks
            output *o = &outs[c->out]; int n = atomic_load(&o->count) + 2 + (int)rnd(12);
            if (o->mode == NEVER && n > 8) n = 8;
            if (atomic_load(&o->count) >= n) continue;
            atomic_store(&o->limit, n);
            sf_req q = to(c, 5); ask(&q); wait_blocks(c->out, n); c->on = 1;
        } else if (what == 8 && rnd(2)) end((int)(c - list));
        else {
            sf_req q = to(c, (const unsigned[]){0, 1, 2, 3, 7, 8, 9, 10, 77}[rnd(9)]); q.in = (const uint8_t *)par; q.nin = rnd(3) ? 4 : 3;
            ask(&q);
        }
    }
    while (nlist > 4) end(0);
    for (int i = 0; i < nlist; i++) if (list[i].on) stop(&list[i]);
    for (int s = 0; s < 10 + sessions; s++) { sf_req q = {.slot = s, .cmd = SF_CLOSE}; ask(&q); }   // whole sessions, a domain with all its objects
    int blocks = 0;
    for (int o = 0; o < atomic_load(&nouts); o++) {
        blocks += atomic_load(&outs[o].count);
        CHECK(atomic_load(&outs[o].closed) == 1, "output %d closed %d times", o, atomic_load(&outs[o].closed));
        TRACED("output %d: %d blocks %llx\n", o, atomic_load(&outs[o].count), (unsigned long long)hash(7, block_sum[o], sizeof block_sum[o]));
    }
    CHECK(atomic_load(&signals) == blocks, "%d signals, %d blocks", atomic_load(&signals), blocks);
}

static char lines[2][TRACE];
static long total;
static void side(int s, uint64_t seed) {   // one run, its log lines in lines[s]
    char path[] = "/tmp/audren_service_XXXXXX"; int fd = mkstemp(path), err = dup(2);
    unlink(path); dup2(fd, 2);
    serve = s ? pn_hz_audren_svc_serve : dm_audren_serve; tr = trace[s];
    run(seed);
    dup2(err, 2); close(err);
    ssize_t n = pread(fd, lines[s], TRACE - 1, 0); lines[s][n > 0 ? n : 0] = 0; close(fd);
    trace[s][used] = 0; total += (long)used;
}
static void same(const char *what, const char *a, const char *b, uint64_t seed) {
    size_t i = 0, line = 0; while (a[i] && a[i] == b[i]) { if (a[i] == '\n') line = i + 1; i++; }
    CHECK(a[i] == b[i], "run %llu, %s:\n  C    %.300s\n  Rust %.300s", (unsigned long long)seed, what, a + line, b + line);
}
static void *close_session(void *arg) {
    sf_req q = {.slot = 2, .cmd = SF_CLOSE};
    serve(&q);
    return arg;
}
static void two_closes(void) {   // of one renderer at once (the old C joined its thread twice): one opened meanwhile keeps its place
    serve = pn_hz_audren_svc_serve; tr = trace[1]; used = 0; objects = sessions = 0; atomic_store(&nouts, 0); memset(outs, 0, sizeof outs); next_mode = AT_ONCE;
    int32_t par[8] = {48000, 240};
    atomic_store(&outs[0].limit, 1); atomic_store(&outs[1].limit, 1 << 30);
    sf_req q = {.slot = 2, .domain = 1, .obj = 1, .in = (const uint8_t *)par, .nin = sizeof par}; ask(&q);
    client first = {2, 1, q.child, 0, 1};
    q = to(&first, 5); ask(&q); wait_blocks(0, 1);   // its thread stands in append
    pthread_t t; pthread_create(&t, NULL, close_session, NULL);
    for (int i = 0; i < 100; i++) nap();
    q = to(&first, SF_CLOSE); ask(&q);
    q = (sf_req){.slot = 1, .in = (const uint8_t *)par, .nin = sizeof par}; ask(&q);
    client second = {sf_session_slot(q.move), 0, 0, 1, 0};
    while (atomic_load(&nouts) < 2) nap();
    atomic_store(&outs[0].limit, 1 << 30); pthread_join(t, NULL);
    int32_t rate = 0; q = to(&second, 0); ask(&q); memcpy(&rate, q.out, sizeof rate);
    CHECK(rate == 48000 && atomic_load(&nouts) == 2, "the renderer opened during two closes of another is gone");
    q = to(&second, SF_CLOSE); ask(&q);
    CHECK(atomic_load(&outs[0].closed) == 1 && atomic_load(&outs[1].closed) == 1, "an output is not closed");
}
int main(int argc, char **argv) {
    int runs = argc > 1 ? atoi(argv[1]) : 8;
    for (int i = 0; i < 3000; i++) wave[i] = (int16_t)(i * 7919);
    CHECK(dm_audren_served() == 1 && pn_hz_audren_svc_served(&host) == 1, "served");
    static const char *const reached[] = {"more than 4 renderers open", "without its buffers", "bytes says", "output needs", "is not mixed", "first RequestUpdate", "renderer runs at", "renderer closed",
        "manager command", "renderer command", "bytes of arguments", "revision EV,"};
    int seen[sizeof reached / sizeof *reached] = {0};
    for (int i = 1; i <= runs; i++) {
        uint64_t seed = (uint64_t)i * 88172645463325252ull;
        side(0, seed); side(1, seed);
        same("the answers", trace[0], trace[1], (uint64_t)i); same("the log", lines[0], lines[1], (uint64_t)i);
        for (size_t k = 0; k < sizeof seen / sizeof *seen; k++) seen[k] |= strstr(lines[0], reached[k]) != NULL;
    }
    two_closes();
    for (size_t k = 0; k < sizeof seen / sizeof *seen; k++) CHECK(seen[k], "never reached: %s", reached[k]);
    printf("compare_audren_service: %d runs, %ld bytes compared, %ld failed\n", runs, total, failed);
    return failed != 0;
}
