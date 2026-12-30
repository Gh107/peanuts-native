// The stand-ins nvn_tex.c is built with
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_tex.h"

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
#ifdef NEW
#include "rust_calls.h"
#define nvn_tex_layout(d, l) pn_tex_layout(d, false, l)
static void set_env(const char *name, const char *value) { pn_rt_env_set_override(name, value); }
#else
static const char *sparse3d;
static const char *pn_env_get(const char *name) { return !strcmp(name, "DM_SPARSE3D_STD") ? sparse3d : NULL; }
static void set_env(const char *name, const char *value) { (void)name; sparse3d = value; }
#endif
