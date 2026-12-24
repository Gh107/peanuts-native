// SPDX-License-Identifier: GPL-3.0-only
// What the memory rows write, as engine/host/fpslocker_rows.h had it before crates/rt-horizon/src/fps_memory.rs. Without the time step pairs, which that header
// still writes. For compare_fps_memory.c.
#include <math.h>
#include <stdint.h>
#include <string.h>
typedef int (*fpw_read_fn)(uint64_t, void *, size_t);
typedef void (*fpw_write_fn)(uint64_t, uint32_t);
typedef void (*fpw_write16_fn)(uint64_t, uint16_t);
static inline int fpw_rate_ok(const PnFpwRows *rows, int fps) {
  if (fps < 15 || fps > 120)
    return 0;
  for (unsigned i = 0; i < rows->n; i++)
    if ((rows->row[i].kind == 5 || rows->row[i].kind == 20) && 60 % fps) // vsync_index_u32
      return 0;
  return 1;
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
                                         double elapsed,
                                         fpw_read_fn read, fpw_write_fn write,
                                         fpw_write16_fn write16) {
  if (!fpw_rate_ok(rows, fps))
    return 0;
  unsigned applied = 0;
  for (unsigned i = 0; i < rows->n; i++) {
    const PnFpwRow *r = &rows->row[i];
    if (r->kind == 10 || r->kind == 16 || r->kind == 22)   // zero_u8: fpw_apply_bytes
      continue;
    uint64_t ptr = fpw_address(r, base, aux, read);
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
