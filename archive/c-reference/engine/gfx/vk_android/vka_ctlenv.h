// The switches set live by "env KEY=VALUE" control lines (vka_ctl.c, peanuts-docs/development/android/TESTING.md "Live control"): the queue the control thread fills,
// the override table the replay reads before the process environment, and a string switch's cache for a call site on one thread.
// The process environment is never changed while the game runs. Bionic's setenv of a new name reallocates the environ array (the old one is freed) and unsetenv moves
// its entries down, while the present, draw and game threads walk that array in getenv every frame: a read of freed memory. A switch set live is read through the table
// (vka_env_str, VKA_ENV, VKA_ENV_STR in vka.h); a switch read with getenv takes the line at the next start.
// Kept free of Vulkan and Android headers so the host tests build it (engine/host/tests/t_android_ctlenv.c)
#pragma once
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../include/pn_rt_env.h"

enum { VKA_CTLENV_N = 64, VKA_CTLENV_KEY = 64, VKA_CTLENV_VAL = 256 };
typedef struct { char key[VKA_CTLENV_KEY]; char val[VKA_CTLENV_VAL]; int set; } vka_ctlenv_ovr;   // set 0: cleared ("env KEY="), reads as unset
typedef struct { char key[VKA_CTLENV_KEY]; char val[VKA_CTLENV_VAL]; } vka_ctlenv_line;
typedef struct { pthread_mutex_t mu; vka_ctlenv_ovr ovr[VKA_CTLENV_N]; int novr; vka_ctlenv_line pend[VKA_CTLENV_N]; int npend; } vka_ctlenv_tab;
#define VKA_CTLENV_INIT {.mu = PTHREAD_MUTEX_INITIALIZER}

static inline const vka_ctlenv_ovr *vka_ctlenv_find_locked(const vka_ctlenv_tab *t, const char *key) {
    for (int i = 0; i < t->novr; i++) if (!strcmp(t->ovr[i].key, key)) return &t->ovr[i];
    return NULL;
}
// A switch as the replay sees it: the live value when a line set it (unset when a line cleared it), else the process environment's. 1 = set and not empty (out holds it)
static inline int vka_ctlenv_get(vka_ctlenv_tab *t, const char *key, char *out, size_t n) {
    pthread_mutex_lock(&t->mu);
    const vka_ctlenv_ovr *o = vka_ctlenv_find_locked(t, key);
    const char *v = o ? (o->set ? o->val : NULL) : pn_env_get(key);
    int r = v && *v; if (r && n) snprintf(out, n, "%s", v);
    pthread_mutex_unlock(&t->mu);
    return r;
}
// The control thread: queues a line for the next frame boundary (a second line for a key replaces the queued value). 1 queued, 0 dropped (VKA_CTLENV_N keys queued already),
// -1 the key or value too long
static inline int vka_ctlenv_queue(vka_ctlenv_tab *t, const char *key, const char *val) {
    if (!*key || strlen(key) >= VKA_CTLENV_KEY || strlen(val) >= VKA_CTLENV_VAL) return -1;
    pthread_mutex_lock(&t->mu);
    int i = 0; while (i < t->npend && strcmp(t->pend[i].key, key)) i++;
    int ok = i < VKA_CTLENV_N;
    if (ok) { if (i == t->npend) t->npend++; snprintf(t->pend[i].key, VKA_CTLENV_KEY, "%s", key); snprintf(t->pend[i].val, VKA_CTLENV_VAL, "%s", val); }
    pthread_mutex_unlock(&t->mu);
    return ok;
}
// The frame boundary: the queued lines go into the override table and nowhere else (no setenv). out gets the lines, st[i] 1 applied, 0 dropped (VKA_CTLENV_N switches set live
// already and this key is not one of them); returns the number of lines
static inline int vka_ctlenv_apply(vka_ctlenv_tab *t, vka_ctlenv_line *out, int *st) {
    pthread_mutex_lock(&t->mu);
    int n = t->npend; memcpy(out, t->pend, (size_t)n * sizeof out[0]); t->npend = 0;
    for (int i = 0; i < n; i++) {
        int j = 0; while (j < t->novr && strcmp(t->ovr[j].key, out[i].key)) j++;
        if (j == t->novr) { if (t->novr == VKA_CTLENV_N) { st[i] = 0; continue; } t->novr++; }
        snprintf(t->ovr[j].key, VKA_CTLENV_KEY, "%s", out[i].key); snprintf(t->ovr[j].val, VKA_CTLENV_VAL, "%s", out[i].val); t->ovr[j].set = out[i].val[0] != 0;
        st[i] = 1;
    }
    pthread_mutex_unlock(&t->mu);
    return n;
}

// A string switch read at use, cached for one call site on one thread (VKA_ENV_STR: the cache is _Thread_local), refreshed when the switches' generation moved: while
// nothing changed a read is one compare, cheaper than getenv's walk of the environment. gen 0 never matches (the generation starts at 1). The value is cut at VKA_CTLENV_SVAL - 1
// characters (a live value is at most VKA_CTLENV_VAL - 1)
enum { VKA_CTLENV_SVAL = 1024 };
typedef struct { uint32_t gen; int set; char v[VKA_CTLENV_SVAL]; } vka_ctlenv_strc;
static inline const char *vka_ctlenv_str(vka_ctlenv_strc *c, uint32_t gen, vka_ctlenv_tab *t, const char *key) {
    if (c->gen != gen) { c->set = vka_ctlenv_get(t, key, c->v, sizeof c->v); c->gen = gen; }
    return c->set ? c->v : NULL;
}
