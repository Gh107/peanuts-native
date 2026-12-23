// SPDX-License-Identifier: GPL-3.0-only
// An implementation of crates/rt-nvn by its NVN name, with the signature nvn_protos.h has for it
#pragma once
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_protos.h"
#include "pn_nvn.h"
// (the slots as the game finds them: the entries of nvn_entry.S are not here)
static void *rust_named(const char *name) {
    static int filled; if (!filled++) { static const PnNvnEntries none = {(void *)1, (void *)2, (void *)3}; pn_nvn_slots_fill(NULL, 0, &none, false); }
    for (int i = 0; i < PN_NVN_NAMES; i++) if (!strcmp(nvn_names[i], name)) { const void *call = nvn_big_real[i] ? nvn_big_real[i] : nvn_slot[i].call; if (call != (void *)1) return (void *)call; }
    printf("%s is not there\n", name); exit(1);
}
// What a test's host does not have: none of the pointers may be null
static void rust_none(void) { puts("not this test's"); exit(1); }
#define RUST_NONE .room = (void *)rust_none, .named = (void *)rust_none, .place = (void *)rust_none, .call_site = (void *)rust_none, .unmapped = (void *)rust_none, .switch_ = (void *)rust_none
#define RUST(name) ({ static void *fn_; if (!fn_) fn_ = rust_named(#name); (NVNT_##name)fn_; })
