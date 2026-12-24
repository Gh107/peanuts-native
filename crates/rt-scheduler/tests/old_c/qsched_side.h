// SPDX-License-Identifier: GPL-3.0-only
// One scheduler with a stand-in replay, for compare_qsched.c: built once with old_qsched.h and once with today's vka_qsched.h (SIDE names the functions, the
// other macros the fields that moved to Rust)
#include "qsched_ops.h"
static qs sc;
static side_log *g_log;
static uint64_t g_done, g_now;
static void note(uint32_t what, uint64_t a, uint64_t b) { if (g_log->n < LOG_N) g_log->e[g_log->n] = (log_entry){what, a, b}; g_log->n++; }
static RUN_T run(void *c, SUB_T *p) {
    (void)c; qs_sub *s = (qs_sub *)p;
    int parked = 0;
    const op *o = (const op *)s->cont.p;   // the submission's next op
    if (!s->resumed) o = (const op *)s->h[0];
    for (; o->kind != OP_LAST && !parked; o++) {
        switch (o->kind) {
        case OP_DRAW: note(1, o->value, W(s).fence); break;
        case OP_SIGNAL: qs_event_replayed(&sc, o->word, o->mode, o->value); note(2, qs_ev_value(&sc, o->word), W(s).fence); break;
        case OP_WAIT: parked = !qs_wait_event(&sc, o->word, o->mode, o->value); break;
        case OP_SYNC: parked = !qs_wait_sync(&sc, (const uint8_t *)o); break;
        }
    }
    if (parked) { s->resumed = 1; s->cont.p = (const uint8_t *)o; }
    note(parked ? 3 : 4, W(s).fence, qs_commit(&sc, W(s).fence, !parked));
    return parked;
}
static uint64_t done(void *c) { (void)c; return g_done; }
static uint64_t now(void *c) { (void)c; return g_now; }
static void timeout(void *c, const SUB_T *s) { (void)c; note(5, s->fence, s->t_park); }
static void noted(void *c, int what, const SUB_T *s) { (void)c; note(16 + (uint32_t)what, s ? s->fence : 0, what == 3 ? (uint64_t)sc.pass_src : 0); }
static RUN_T gate(void *c, SUB_T *s, WORD_T w, uint32_t mode, uint32_t value) { (void)c; note(6, s->fence, value + mode); return (uintptr_t)w >> 2 & 1; }
void SIDE(reset)(side_log *log) {
    EVENTS_FREE; memset(&sc, 0, sizeof sc);
    INIT; sc.run = run; sc.done = done; sc.now = now; sc.timeout = timeout; sc.note = noted; sc.gate = gate; sc.park_ns = 1000;
    g_log = log; g_done = g_now = 0;
}
void SIDE(clock)(uint64_t d, uint64_t n) { g_done = d; g_now = n; }
void SIDE(submit)(const submission *t) {
    qs_sub *s = calloc(1, sizeof *s);
    W(s).serial = t->serial; W(s).fence = t->fence; W(s).frame = t->frame; W(s).wait_fence = t->wait_fence;
    if (t->fence) {
        const uint8_t **h = malloc(sizeof *h); h[0] = (const uint8_t *)t->ops; s->h = h; s->nh = 1;
        s->ws = calloc(OPS_N, sizeof *s->ws);
        for (const op *o = t->ops; o->kind != OP_LAST; o++) if (o->kind == OP_SYNC) s->ws[s->nws++] = (qs_wsnap){(const uint8_t *)o, o->fence};
        const op *f = t->ops;   // the first wait, when it comes before every signal
        while (f->kind == OP_DRAW) f++;
        if (t->whole && f->kind == OP_WAIT) { W(s).w0kind = 1; W(s).w0word = (WORD_T)f->word; W(s).w0mode = f->mode; W(s).w0value = f->value; }
        if (t->whole && f->kind == OP_SYNC) { W(s).w0kind = 2; W(s).w0fence = f->fence; }
    }
    qs_submit(&sc, s);
}
void SIDE(poll)(void) { note(7, (uint64_t)qs_poll(&sc), 0); }
void SIDE(force)(int why) { qs_force_all(&sc, why); }
void SIDE(ban)(const volatile uint32_t *w) { qs_gate_ban(&sc, w); }
void SIDE(state)(side_state *o, const volatile uint32_t *words, int n) {
    memset(o, 0, sizeof *o);
    uint64_t v[] = {F_LO, F_SIG, F_NDEF, F_NMARK, E_N, E_CAP, E_PEAK, qs_park_min(&sc), (uint64_t)qs_parked(&sc), sc.n_park, sc.n_whole, sc.n_release, sc.n_gate, sc.n_pass_queued, sc.n_pass_old, sc.n_pass_mem};
    _Static_assert(sizeof v == sizeof o->v, "every number has its place");
    memcpy(o->v, v, sizeof v);
    for (int i = 0; i < QS_NWHY; i++) o->force[i] = sc.n_force[i];
    for (int i = 0; i < n; i++) o->sum = (o->sum ^ qs_ev_value(&sc, words + i)) * 0x100000001b3ull + (uint64_t)CPU_EVENT(words + i);
}
uint64_t SIDE(commit)(uint64_t fence, int last) { return qs_commit(&sc, fence, last); }
int SIDE(whole)(uint64_t fence) { return F_WHOLE(fence); }
