// The stand-ins nvn_device.c is built with
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_obj.h"
#ifdef NEW
#include "rust_calls.h"
#endif

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)
#define OLOG(...) ((void)0)
#define B(x) ((x) & 0xff)
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
#define DM_SDK_OLD(major) ((major) > 0 && (major) <= 10)
static const char *api;
static const char *switch_of(const char *name) { (void)name; return api; }
#define pn_env_get switch_of
#ifndef NEW
static int nvn_gob_switch2;
#endif
static void *nvn_lookup(const char *name) { (void)name; return NULL; }
static uint64_t guest_ns(void) { return 0; }
static uint64_t pn_sched_gpu_ticks_to_ns(uint64_t t) { return t; }
void gpb_set_origin_lower_left(int on) { (void)on; }
void gpb_set_depth_zero(int on) { (void)on; }

// the game's sdk and its own GLSLC, in place of the weak ones of nvn_device.c
static int sdk, ounce, sdk_items, code[3];
static int dm_sdk_major(void) { return sdk; }
static int dm_sdk_ounce(void) { return ounce; }
static int dm_sdk_nvn2_item(unsigned item, int *out) { if (!sdk_items || item % 3 == 0) return 0; *out = (int)item + 1000; return 1; }
static int dm_glslc_gpu_code(int *major, int *minor) { *major = code[1]; *minor = code[2]; return code[0]; }
