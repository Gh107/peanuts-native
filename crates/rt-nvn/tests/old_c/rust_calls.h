// SPDX-License-Identifier: GPL-3.0-only
// An implementation of crates/rt-nvn by its NVN name, with the signature nvn_protos.h has for it
#pragma once
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_protos.h"
#include "pn_nvn.h"
static void *rust_named(const char *name) {
    size_t n; const PnNvnImpl *of;
    for (size_t part = 0; (of = pn_nvn_implementations(part, &n)); part++) for (size_t i = 0; i < n; i++) if (!strcmp(of[i].name, name)) return (void *)of[i].call;
    printf("%s is not there\n", name); exit(1);
}
// What a test's host does not have: none of the pointers may be null
static void rust_none(void) { puts("not this test's"); exit(1); }
#define RUST_NONE .room = (void *)rust_none, .named = (void *)rust_none, .place = (void *)rust_none, .call_site = (void *)rust_none, .unmapped = (void *)rust_none, .switch_ = (void *)rust_none
#define RUST(name) ({ static void *fn_; if (!fn_) fn_ = rust_named(#name); (NVNT_##name)fn_; })
