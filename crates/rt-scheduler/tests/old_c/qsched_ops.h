// SPDX-License-Identifier: GPL-3.0-only
// What compare_qsched.c gives both schedulers and what they answer
#pragma once
#include <stdint.h>
enum { OP_LAST, OP_DRAW, OP_SIGNAL, OP_WAIT, OP_SYNC, OPS_N = 12, LOG_N = 1 << 16 };
typedef struct { uint32_t kind, mode, value; volatile uint32_t *word; uint64_t fence; } op;
typedef struct { uint64_t serial, fence, frame, wait_fence; int whole; op ops[OPS_N]; } submission;   // fence 0: a queue-level wait for wait_fence
typedef struct { uint64_t what, a, b; } log_entry;
typedef struct { uint32_t n; log_entry e[LOG_N]; } side_log;
typedef struct { uint64_t v[16], force[8], sum; } side_state;
#define DECLARE(side) \
    void side##_reset(side_log *log); void side##_clock(uint64_t done, uint64_t now); void side##_submit(const submission *t); void side##_poll(void); \
    void side##_force(int why); void side##_ban(const volatile uint32_t *w); void side##_state(side_state *o, const volatile uint32_t *words, int n); \
    uint64_t side##_commit(uint64_t fence, int last); int side##_whole(uint64_t fence);
DECLARE(old)
DECLARE(new)
