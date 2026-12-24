// restricted reviewed memory-row evaluator and dynamic timing extensions.
// reviewed FPSLocker Warehouse operations; no runtime YAML or
// arbitrary expression evaluation.
#ifndef DM_FPSLOCKER_ROWS_H
#define DM_FPSLOCKER_ROWS_H
#include <math.h>
#include <stdint.h>
#include <string.h>
#include "../include/pn_horizon.h"   // PnFpwRows, and how a spec is read (crates/rt-horizon/src/fps_rows.rs)
typedef int (*fpw_read_fn)(uint64_t, void *, size_t);
typedef void (*fpw_write_fn)(uint64_t, uint32_t);
typedef void (*fpw_write16_fn)(uint64_t, uint16_t);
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
static inline int fpw_rate_ok(const PnFpwRows *rows, int fps) {
  if (fps < 15 || fps > 120)
    return 0;
  for (unsigned i = 0; i < rows->n; i++)
    if ((rows->row[i].kind == 5 || rows->row[i].kind == 20) && 60 % fps) // vsync_index_u32
      return 0;
  return 1;
}
// the seconds a time_step_pair_f32 row publishes for this frame (fpw_apply_context_storage); 0 without such a row, or with no step to publish.
static inline double fpw_pair_seconds(const PnFpwRows *rows, int fps,
                                      double pair_elapsed) {
  if (!fpw_rate_ok(rows, fps) || !isfinite(pair_elapsed) || pair_elapsed <= 0)
    return 0;
  for (unsigned i = 0; i < rows->n; i++)
    if (rows->row[i].kind == 13)
      return pair_elapsed > rows->row[i].b ? rows->row[i].b : pair_elapsed;
  return 0;
}
// Apply the time-step ceiling even if the nominal floor exceeds it.
static inline double fpw_clamp_step(double elapsed, double floor, double ceiling) {
  if (elapsed < floor)
    elapsed = floor;
  return elapsed > ceiling ? ceiling : elapsed;
}
static inline uint64_t fpw_address(const PnFpwRow *r, uint64_t base,
                                   uint64_t aux, fpw_read_fn read) {
  uint64_t p = r->aux ? aux : base;
  if (!p || r->offset > UINT64_MAX - p)
    return 0;
  p += r->offset;
  if (!r->direct) {
    if (!read(p, &p, 8) || !p)
      return 0;
    for (unsigned k = 0; k < r->nchain; k++) {
      if (r->chain[k] > UINT64_MAX - p)
        return 0;
      p += r->chain[k];
      if (k + 1 < r->nchain && (!read(p, &p, 8) || !p))
        return 0;
    }
  }
  return p;
}
static inline int fpw_effective_cap(const PnFpwRows *rows, uint64_t base,
                                    uint64_t aux, int fps, fpw_read_fn read) {
  for (unsigned i = 0; i < rows->n; i++) {
    const PnFpwRow *r = &rows->row[i];
    if (r->kind != 10 && r->kind != 16)
      continue;
    uint64_t a = fpw_address(r, base, aux, read);
    uint32_t v = 0;
    if (a && read(a, &v, r->kind == 16 ? 4 : 1) &&
        (r->kind == 16 ? v > (unsigned)r->a : v == (unsigned)r->a))
      fps = (int)r->b;
  }
  return fps;
}
static inline unsigned fpw_apply_context_storage(const PnFpwRows *rows,
                                         uint64_t base, uint64_t aux, int fps,
                                         double elapsed, double pair_elapsed,
                                         fpw_read_fn read, fpw_write_fn write,
                                         fpw_write16_fn write16, fpw_write64_fn write64) {
  if (!fpw_rate_ok(rows, fps))
    return 0;
  unsigned applied = 0;
  for (unsigned i = 0; i < rows->n; i++) {
    const PnFpwRow *r = &rows->row[i];
    if (r->kind == 10 || r->kind == 16 || r->kind == 22)   // zero_u8: fpw_apply_bytes
      continue;
    uint64_t ptr = fpw_address(r, base, aux, read);
    if (r->kind == 13) {
      uint64_t cur;
      if (!write64 || !ptr || (ptr & 7) || ptr > UINT64_MAX - 8 ||
          !isfinite(pair_elapsed) || pair_elapsed <= 0 || !read(ptr, &cur, 8))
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
      continue;
    }
    if (r->kind == 12) {
      uint16_t cur[2];
      if (!write16 || !ptr || (ptr & 1) || ptr > UINT64_MAX - r->copies * 2 ||
          !read(ptr, cur, r->copies * 2)) continue;
      for (unsigned c = 0; c < r->copies; c++)
        if (cur[c]) { write16(ptr + c * 2, 0); applied++; }
      continue;
    }
    uint32_t cur[2];
    if (!ptr || (ptr & 3) || ptr > UINT64_MAX - r->copies * 4 ||
        !read(ptr, cur, r->copies * 4))
      continue;
    uint32_t value = 0;
    if (r->kind == 14)
      value = (uint32_t)r->a;
    else if (r->kind == 17) { // integer ticks per frame
      value = r->ticks / (unsigned)fps;
      if (r->ticks_max > 1 && isfinite(elapsed) && elapsed > 0) {
        double measured = elapsed * r->ticks;
        if (measured > value)
          value = measured >= r->ticks_max ? r->ticks_max : (uint32_t)(measured + 0.5);
      }
    }
    else if (r->kind == 11)
      value = (uint32_t)fps;
    else if (r->kind == 5)
      value = 60 / (unsigned)fps;
    else if (r->kind == 20) // vsync_index_u32
      value = 60 / (unsigned)fps - 1;
    else if (r->kind == 21) // The host paces presents at rates that do not divide 60.
      value = fps >= 60 ? 1 : 60 / (unsigned)fps;
    else if (r->kind != 1) {
      float f = r->kind == 2 ? (float)fps : 1000.f / (float)fps;
      if (r->kind == 4)
        f = truncf(f * 100.f) / 100.f;
      if (r->kind == 6)
        f = (r->a / (float)fps) * r->b;
      if (r->kind == 7)
        f = r->a * (1000.f / (float)fps) * r->b;
      if (r->kind == 8)
        f = ((float)fps / r->a) * r->b;
      if (r->kind == 18) // target_offset_f32
        f = ((float)fps + r->a) * r->b;
      if (r->kind == 19) // frame_offset_ms_f32
        f = r->b * (1000.f / ((float)fps + r->a));
      if (r->kind == 9) // Shared time-step limits also apply to scaled elapsed time.
        f = (float)fpw_clamp_step(elapsed * r->a, r->a / fps, r->b);
      // Reciprocal of the same clamped elapsed time used by time_ratio_f32:
      // games can consume seconds, a speed ratio and FPS in separate paths.
      if (r->kind == 15) {
        if (!isfinite(elapsed) || elapsed < 0) continue;
        double seconds = fpw_clamp_step(elapsed, r->a / fps, r->b);
        f = (float)(r->a / seconds);
      }
      memcpy(&value, &f, 4);
    }
    for (unsigned c = 0; c < r->copies; c++)
      if (cur[c] != value) {
        write(ptr + c * 4, value);
        applied++;
      }
  }
  return applied;
}
// the zero_u8 rows, a byte each cleared through write8 (an atomic byte store: the neighbouring bytes are the game's), at any address; the
// other kinds are fpw_apply_context_storage's. Returns how many bytes were written
typedef void (*fpw_write8_fn)(uint64_t, uint8_t);
static inline unsigned fpw_apply_bytes(const PnFpwRows *rows, uint64_t base, uint64_t aux, int fps, fpw_read_fn read, fpw_write8_fn write8) {
  if (!write8 || !fpw_rate_ok(rows, fps))
    return 0;
  unsigned applied = 0;
  for (unsigned i = 0; i < rows->n; i++) {
    const PnFpwRow *r = &rows->row[i];
    if (r->kind != 22)
      continue;
    uint64_t ptr = fpw_address(r, base, aux, read);
    if (!ptr || ptr > UINT64_MAX - r->copies)
      continue;
    for (unsigned c = 0; c < r->copies; c++) {
      uint8_t cur;
      if (read(ptr + c, &cur, 1) && cur) { write8(ptr + c, 0); applied++; }
    }
  }
  return applied;
}
static inline unsigned fpw_apply_context_width(const PnFpwRows *rows,
                                         uint64_t base, uint64_t aux, int fps,
                                         double elapsed, fpw_read_fn read,
                                         fpw_write_fn write, fpw_write16_fn write16) {
  return fpw_apply_context_storage(rows, base, aux, fps, elapsed, elapsed,
                                    read, write, write16, NULL);
}
static inline unsigned fpw_apply_context(const PnFpwRows *rows,
                                         uint64_t base, uint64_t aux, int fps,
                                         double elapsed, fpw_read_fn read,
                                         fpw_write_fn write) {
  return fpw_apply_context_width(rows, base, aux, fps, elapsed, read, write, NULL);
}
static inline unsigned fpw_apply(const PnFpwRows *rows, uint64_t base,
                                 int fps, fpw_read_fn read,
                                 fpw_write_fn write) {
  return fpw_apply_context(rows, base, 0, fps, 0, read, write);
}
#endif


