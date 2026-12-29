// The stand-ins nvn_sync.c is built with: a GPU that gets on at random, other threads that write a sync at the moments they can, and a GL layer that knows its handles
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include "nvn_protos.h"
#include "nvn_tex.h"
#include "nvn_obj.h"
#ifdef NEW
#include "rust_calls.h"
#endif

static uint64_t sum = 0xcbf29ce484222325ull, random_state;
static void num(uint64_t v) { sum = (sum ^ v) * 0x100000001b3ull; sum ^= sum >> 29; }
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static _Noreturn void die(const char *why) { puts(why); exit(1); }
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define OLOG(...) num(77)
typedef struct { const char *name; void *fn; } nvn_impl;
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__); __attribute__((used, section("swnvn"))) static const nvn_impl e_##name = {#name, (void *)h_##name}; static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
extern const nvn_impl __start_swnvn[], __stop_swnvn[];
// a code address of the game is its module's start: the two builds have the call at another place
typedef struct { const char *name; uint8_t *base; } module_t;
static module_t *module_of(void *p) { static module_t m = {"main"}; m.base = p; return p ? &m : NULL; }
static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }

// ---------- The objects, in pages of their own ----------
enum { SYNCS = 12, PAGE = 4096 };
static struct { _Alignas(PAGE) union { NVNsync game; sync_t s; } sync[SYNCS]; } *game;
static sync_t *asked;       // the sync the game's call is about
static int gone;            // its memory cannot be touched until the call is over
static void other_thread(void) {   // what the game's other threads and a submission do to it meanwhile
    if (!asked) return;
    switch (below(9)) {
        case 0: asked->fence = below(400); asked->fenced = 1; break;   // fenced again
        case 1: if (asked->fenced != 3) asked->fence = below(400); break;
        case 2: if (asked->fenced != 3) asked->magic = 0; break;       // finalized
        case 3: if (asked->fenced != 3) *asked = (sync_t){asked->magic, 0, 0}; break;   // and another made in its place
        default: break;
    }
}
// ---------- The replay ----------
static uint64_t last, released, done_, polls, blocked, given_up;
static void gpu(void) { if (below(2)) released += below(released < last ? last - released + 1 : 1); if (below(2) && done_ < released) done_ += 1 + below(released - done_); }
static int waits(int kind, uint64_t fence, uint64_t timeout) {
    const uint64_t *mark = kind == 1 ? &released : &done_;   // a submission's wait ends at the frame's tail, a window's acquire does not
    num((uint64_t)kind); num(fence); num(timeout);
    if (!timeout) { int is = *mark >= fence; polls++; other_thread(); return is; }
    blocked++; for (int i = 0; i < 4 && *mark < fence; i++) { gpu(); other_thread(); }
    int is = *mark >= fence; given_up += timeout == UINT64_MAX && !is;   // (the host gives up after an hour, or when the GPU hangs)
    if (asked && below(2)) { gone = 1; if (mprotect(game, sizeof *game, PROT_NONE)) die("mprotect"); }   // the game has given the object's memory back
    return is;
}
uint64_t gpb_last_fence(void) { num(3); num(asked ? asked->fenced : 9); return last; }
int gpb_wait(uint64_t fence, uint64_t timeout_ns) { return waits(1, fence, timeout_ns); }
int gpb_wait_acq(uint64_t fence, uint64_t timeout_ns) { return waits(2, fence, timeout_ns); }
void gpb_finish(void) { num(4); num(last); released = done_ = last; }
void gpb_event_cpu_signal(void) { num(5); }
static int locked;
void gpb_queue_wait_fence(uint64_t of, uint64_t fence) { if (!locked) die("no lock"); num(6); num(of); num(fence); }
void gpb_queue_forget(uint64_t of) { if (!locked) die("no lock"); num(7); num(of); }
#ifndef NEW
uint64_t nvn_new_serial(void) { static uint64_t serial; return ++serial; }
#endif
static pthread_mutex_t g_sub_mu;
#define pthread_mutex_lock(m) (locked++, num((uint64_t)((m) == &g_sub_mu)), other_thread())   // the submission that held the lock may have fenced it
#define pthread_mutex_unlock(m) (locked--)
// ---------- The GL layer ----------
enum { HANDLES = 1 << 20 };
static uint8_t handles[HANDLES]; static uint64_t handed, freed;
uint64_t nvn_gl_sync_from_gl(const void *glsync) {
    num(8); num((uint64_t)(uintptr_t)glsync);
    if (below(6) == 0) return 0;
    uint64_t h = ++handed; if (h >= HANDLES) die("no more GL handles"); handles[h] = 1; return h;
}
int nvn_gl_sync_wait(uint64_t h, uint64_t timeout_ns) { num(9); num(h); num(timeout_ns); num(h < HANDLES ? handles[h] : 9); return below(4) != 0; }
void nvn_gl_sync_free(uint64_t h) { num(10); num(h); if (h >= HANDLES || handles[h] != 1) die("a GL handle freed twice"); handles[h] = 0; freed++; }
uint64_t nvn_gl_sync_to_gl(uint64_t fence, uint32_t fenced) { num(11); num(fence); num(fenced); return below(5) ? 0x5000 + below(64) * 16 : 0; }
#ifdef NEW
#define COUNTER(name) extern _Atomic uint64_t name
COUNTER(nvn_sync_low_n); COUNTER(g_sync_ns); extern _Atomic uint64_t nvn_sync_wait_n[5];
static void call_site(uint64_t at, char *to, size_t size) { module_t *m = module_of((void *)at); snprintf(to, size, "%s+%#llx", m ? m->name : "?", (unsigned long long)(m ? at - (uint64_t)m->base : at)); }
__attribute__((constructor)) static void rec_setup(void) { static PnNvnRecHost host = {RUST_NONE}; host.call_site = call_site; pn_nvn_rec_setup(&host); }
#endif
