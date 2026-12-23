// What nvn_capture.c is compared with: a chunk in one piece for the old C, in several for today's, as the capture writes a memory region
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_capture.h"

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static uint64_t random_state = 1;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
#ifdef NEW
static void put_parts(cap_writer *w, uint32_t tag, uint32_t submit, const uint8_t *data, size_t n, size_t part) {
    cap_begin(w, tag, submit, n);
    for (size_t at = 0; at < n; at += part) cap_bytes(w, data + at, n - at < part ? n - at : part);
}
#else
#define put_parts(w, tag, submit, data, n, part) ((void)(part), cap_put(w, tag, submit, data, n, 0))
#endif
