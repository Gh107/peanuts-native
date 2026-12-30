// SPDX-License-Identifier: GPL-3.0-only
// The implementations of crates/rt-nvn by their NVN names, with the signatures nvn_protos.h has for them, and what the crate's host part (src/host) needs of a test
#pragma once
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_protos.h"
#include "pn_engine_config.h"
#include "pn_nvn.h"
// the entries of nvn_entry.S, which are not here: a slot has the implementation behind them in nvn_big_real
void nvn_unimpl_entry(void) {} void nvn_big_entry(void) {} void nvn_prof_entry(void) {}
static void *rust_named(const char *name) {   // (the slots are filled before main: host.rs pn_nvn_init, which the link names)
    for (int i = 0; i < PN_NVN_NAMES; i++) if (!strcmp(nvn_names[i], name)) { const void *call = nvn_big_real[i] ? nvn_big_real[i] : nvn_slot[i].call; if (call != (void *)nvn_unimpl_entry) return (void *)call; }
    printf("%s is not there\n", name); exit(1);
}
#define RUST(name) ({ static void *fn_; if (!fn_) fn_ = rust_named(#name); (NVNT_##name)fn_; })
// a switch as the host has it from the launcher; NULL: not set
static void rust_switch(const char *name, const char *value) { pn_rt_env_set_override(name, value); }
static void rust_switches(const char *all) {   // NAME=value;NAME=value, or - for none
    for (const char *part = all; part && *part; part = strchr(part, ';') ? strchr(part, ';') + 1 : NULL) {
        char name[256]; snprintf(name, sizeof name, "%.*s", (int)strcspn(part, ";"), part);
        char *is = strchr(name, '='); if (is) { *is = 0; rust_switch(name, is + 1); }
    }
}
// names.rs: the front end's inside
extern void (*test_named)(int kind, uint64_t at, uint64_t size); void (*test_named)(int, uint64_t, uint64_t);   // a set's own answer to a command that names an address
void test_shader_pools_live(int n); void test_name(int kind, uint64_t at, uint64_t size); int test_names_code(int kind, uint64_t at, uint64_t size); int test_is_data(int kind, uint64_t at, uint64_t size);
int test_code_readable(uint64_t at, uint64_t size); void test_pool_report(uint64_t present); void test_pool_census(uint64_t present); void test_pool_used(const void *pool, int kind, int64_t at, uint64_t size);
void test_flush_track(const void *texture); void test_flushed(const void *at, uint64_t size); void test_flush_forget(uint64_t serial); void test_flush_forget_pool(const void *pool);
void test_frame(uint64_t frame); int test_table_flush(void); int test_submission_free(void); uint64_t dm_nvn_sub_cpu_ns(void);
