// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's file system (crates/rt-horizon/src/host_os/fs) for a test on a computer: its hooks under the names they had in C (host_hooks.h), on real folders, with the Android
// host's own copies and swaps of a save and its attributes (plat.inc: cut out of engine/host/plat/plat_android.c by tests/fs_host.py), and what it asks the rest of the host.
#pragma once
#define HOOKS_FS
#include "host_hooks.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <pthread.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/xattr.h>
#include <time.h>
#include <unistd.h>
#include "plat.inc"

struct dm_flags g_flag; uint64_t g_t0_ns;
#ifndef OWN_CLOCK
uint64_t plat_clock_ns(clockid_t c) { struct timespec t; clock_gettime(c, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
uint64_t now_ns(void) { return plat_clock_ns(CLOCK_MONOTONIC); }
#endif
#ifndef OWN_PREPARE
void dm_guest_write_prepare(void *a, size_t n) { (void)a; (void)n; }
#endif
int plat_mem_region(uint64_t at, uint64_t *start, uint64_t *size, int *prot) { (void)at, (void)start, (void)size, (void)prot; return -1; }
void dm_thread_service_request(void) {}
void dm_thread_save_request(void) {}
void crash_dump_now(const char *why) { (void)why; }
void *guest_sym(const char *name) { (void)name; return NULL; }
static int game_imports;   // whether main mounts account save data too
int dm_game_imports(const char *prefix) { (void)prefix; return game_imports; }

// The player told that a save failed: how often, and the last errno
static int g_nfail, g_lasterr;
static void told(void *ctx, int err) { (void)ctx; g_nfail++; g_lasterr = err; }
void nxhost_save_failed_callback(void (*)(void *ctx, int err), void *ctx);
__attribute__((constructor)) static void fs_host_start(void) { nxhost_save_failed_callback(told, NULL); pn_hz_host_os_init("", 0x0100000000abcdef, "0100000000ABCDEF", ""); }
// A later setenv, seen by the file system
static void set_env(const char *name, const char *value) { if (value) setenv(name, value, 1); else unsetenv(name); pn_rt_env_refresh(); }
