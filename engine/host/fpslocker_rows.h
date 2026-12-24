// the step a game's clock advances by, and the time_step_pair_f32 rows that publish it; every other memory row is
// crates/rt-horizon/src/fps_memory.rs's, and how a spec is read fps_rows.rs's
#ifndef DM_FPSLOCKER_ROWS_H
#define DM_FPSLOCKER_ROWS_H
#include <math.h>
#include <stdint.h>
#include <string.h>
#include "../include/pn_horizon.h"
typedef void (*fpw_write64_fn)(uint64_t, uint64_t);
/* Five-frame time sampling and the ratio/seconds pair follow MacNativeGames'
 * Wonder runtime/game_patches_wonder.c, commit f7fda5e32a532e5101fee10c2a1fb5c207d6056c.
 *
 * MIT License
 * Copyright (c) 2026 MacNativeGames contributors
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
struct fpw_step_filter {
  double sample[5];
  double carry;
  unsigned count, next;
};
#define FPW_STEP_SNAP 0.1   // fpw_step_whole: a pair step within 10 % of 1/fps is published in whole frames, with the difference carried
// A pause or an invalid interval clears history and leaves the current pair.
static inline int fpw_step_filter_push(struct fpw_step_filter *filter,
                                       double elapsed, double *step) {
  if (!isfinite(elapsed) || elapsed < .001 || elapsed > .25) {
    filter->count = filter->next = 0;
    filter->carry = 0;
    return 0;
  }
  filter->sample[filter->next] = elapsed;
  filter->next = (filter->next + 1) % 5;
  if (filter->count < 5)
    filter->count++;
  double total = 0;
  for (unsigned i = 0; i < filter->count; i++)
    total += filter->sample[i];
  *step = total / filter->count;
  return 1;
}
// Wonder truncates the ratio to whole frames, so 0.98 becomes 0 (#533).
// Carry the rounding difference so a phone holding about 55 fps at a 60 fps target
// still advances the game clock in real time. Bound the debt from fast frames.
static inline void fpw_step_whole(struct fpw_step_filter *filter, int fps,
                                  double *step) {
  if (fps < 15 || fps > 120) {
    filter->carry = 0;
    return;
  }
  double nominal = 1.0 / fps;
  if (fabs(*step - nominal) > nominal * FPW_STEP_SNAP) {
    filter->carry = 0;
    return;
  }
  double total = *step + filter->carry;
  *step = fmax(1.0, round(total / nominal)) * nominal;
  filter->carry = fmax(-nominal, fmin(nominal, total - *step));
}
// the seconds a time_step_pair_f32 row publishes for this frame (fpw_apply_pair); 0 without such a row, or with no step to publish.
static inline double fpw_pair_seconds(const PnFpwRows *rows, int fps,
                                      double pair_elapsed) {
  if (!pn_hz_fpw_rate_ok(rows, fps) || !isfinite(pair_elapsed) || pair_elapsed <= 0)
    return 0;
  for (unsigned i = 0; i < rows->n; i++)
    if (rows->row[i].kind == PnFpwKind_TimeStepPair)
      return pair_elapsed > rows->row[i].b ? rows->row[i].b : pair_elapsed;
  return 0;
}
// publishes the pairs, each as one doubleword; returns how many were written
static inline unsigned fpw_apply_pair(const PnFpwRows *rows, uint64_t base,
                                      uint64_t aux, int fps,
                                      double pair_elapsed, PnFpwRead read,
                                      fpw_write64_fn write64) {
  if (!pn_hz_fpw_rate_ok(rows, fps) || !isfinite(pair_elapsed) || pair_elapsed <= 0)
    return 0;
  unsigned applied = 0;
  for (unsigned i = 0; i < rows->n; i++) {
    const PnFpwRow *r = &rows->row[i];
    if (r->kind != PnFpwKind_TimeStepPair)
      continue;
    uint64_t ptr = pn_hz_fpw_address(r, base, aux, read), cur;
    if (!ptr || (ptr & 7) || ptr > UINT64_MAX - 8 || !read(ptr, &cur, 8))
      continue;
    double held = pair_elapsed > r->b ? r->b : pair_elapsed;
    float seconds = (float)held;
    float ratio = (float)(held * r->a);
    if (!isfinite(seconds) || !isfinite(ratio))
      continue;
    uint32_t lo, hi;
    memcpy(&lo, &ratio, 4); memcpy(&hi, &seconds, 4);
    uint64_t value = (uint64_t)lo | ((uint64_t)hi << 32);
    if (cur != value) { write64(ptr, value); applied++; }
  }
  return applied;
}
// all of a frame's rows, the pairs last; returns how many fields were written
static inline unsigned fpw_apply_frame(const PnFpwRows *rows, uint64_t base,
                                       uint64_t aux, int fps, double elapsed,
                                       double pair_elapsed,
                                       const PnFpwMemory *memory,
                                       fpw_write64_fn write64) {
  unsigned applied = pn_hz_fpw_apply(rows, base, aux, fps, elapsed, memory);
  return applied + fpw_apply_pair(rows, base, aux, fps, pair_elapsed, memory->read, write64);
}
#endif
