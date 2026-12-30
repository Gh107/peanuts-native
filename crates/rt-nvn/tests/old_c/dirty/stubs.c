// The stand-ins nvn_dirty.c is built with
// link: -Wl,--wrap=mprotect
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static uint64_t random_state = 1;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
static void die(const char *why, ...) { puts(why); exit(1); }

#ifdef NEW
#include "rust_calls.h"
#endif
#include "tracker.h"
#ifdef NEW
#define END(at, n) nvn_dirty_remove_range(at, n)
#else
#define END(at, n) nvn_dirty_remove_range(at)
#endif
