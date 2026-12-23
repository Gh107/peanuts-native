// The stand-ins nvn_texture.c's builders and queries are built with
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_protos.h"
#include "nvn_tex.h"
#include "nvn_obj.h"

static uint64_t sum = 0xcbf29ce484222325ull;
static void mix(const void *p, size_t n) { for (const uint8_t *b = p; n--; b++) sum = (sum ^ *b) * 0x100000001b3ull; }
static void num(uint64_t v) { mix(&v, sizeof v); }
#ifdef NEW
#include "rust_calls.h"
#define MODES(o) ((o)->modes)
#define SET_MODES(o, m) ((o)->modes = (m))
#else
#define MODES(o) ((o)->set_swz | (o)->stencil << 1)
#define SET_MODES(o, m) ((o)->set_swz = (m) & 1, (o)->stencil = (m) >> 1 & 1)
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define ONCE_LOG(...) do { static int once_; if (!once_++) LOG("[nvn] " __VA_ARGS__); } while (0)
#define CTX(t) ((const tex_t *)(t))
static const char *pn_env_get(const char *name) { (void)name; return NULL; }
typedef struct { const char *name; void *fn; } nvn_impl;
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__); __attribute__((used, section("swnvn"))) static const nvn_impl e_##name = {#name, (void *)h_##name}; static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
extern const nvn_impl __start_swnvn[], __stop_swnvn[];
static void *rust_named(const char *name) {   // (as rust_calls.h finds the Rust ones)
    for (const nvn_impl *i = __start_swnvn; i < __stop_swnvn; i++) if (!strcmp(i->name, name)) return i->fn;
    printf("%s is not there\n", name); exit(1);
}
#endif
#define TYPED(name, type) ({ static void *at_; if (!at_) at_ = rust_named(#name); mix(#name, sizeof #name); (type)at_; })
