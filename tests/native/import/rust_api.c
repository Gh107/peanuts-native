// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// rust_api.h's names: the functions of the library in RUST_IMPORTER, opened apart from the C of the same names in this program.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include "rust_api.h"

static void *sym(const char *name) {
    static void *lib;
    if (!lib && !(lib = dlopen(getenv("RUST_IMPORTER"), RTLD_NOW | RTLD_LOCAL))) { fprintf(stderr, "%s\n", dlerror()); exit(2); }
    void *f = dlsym(lib, name);
    if (!f) { fprintf(stderr, "%s\n", dlerror()); exit(2); }
    return f;
}
#define FN(ret, name, params, args) ret rs_nximport_##name params { static ret (*f) params; if (!f) f = (ret (*) params)sym("nximport_" #name); return f args; }
typedef void (*Prog)(void *, const char *, long long, long long);
typedef int (*Each)(void *, const char *, unsigned long long, unsigned long long, int);
FN(int, probe, (const char *p, NxImportInfo *o, int m, int *n), (p, o, m, n))
FN(int, probe_all, (const char *p, NxImportInfo **o, int *n), (p, o, n))
FN(int, icon, (const char *f_, const char *t, const char *o), (f_, t, o))
FN(int, write_nup, (const char *o, const char **i, int n, const char *b, Prog p, void *u), (o, i, n, b, p, u))
FN(int, write_nup_take, (const char *o, const char **i, int n, const char *b, const NxTake *t, Prog p, void *u), (o, i, n, b, t, p, u))
FN(int, extract_exefs, (const char *o, const char **i, int n, const char *b, Prog p, void *u), (o, i, n, b, p, u))
FN(void, set_threads, (int n), (n))
FN(void, set_keep_base, (int n), (n))
FN(void, set_program, (int n), (n))
FN(void, cancel, (int n), (n))
FN(int, firmware_fonts, (const char *d, const char *o), (d, o))
FN(int, verify_nup, (const char *n, Each e, void *u), (n, e, u))
FN(int, nup_extract, (const char *n, const char *p, const char *o), (n, p, o))
FN(NxRomfs *, romfs_open, (const char *s), (s))
FN(void, romfs_close, (NxRomfs *r), (r))
FN(uint64_t, romfs_count, (const NxRomfs *r), (r))
FN(const NxRomfsEnt *, romfs_entries, (const NxRomfs *r), (r))
FN(const char *, romfs_names, (const NxRomfs *r, uint64_t *n), (r, n))
FN(int64_t, romfs_find, (const NxRomfs *r, const char *p), (r, p))
FN(int64_t, romfs_read, (const NxRomfs *r, uint64_t i, uint64_t o, void *b, size_t n), (r, i, o, b, n))
FN(int64_t, romfs_read_file, (const char *s, const char *p, void *b, size_t n), (s, p, b, n))
FN(const char *, last_error, (void), ())

// the fixtures read dumps with the C, which takes its keys from here too
#undef nximport_keys
int nximport_keys(const char *path);
int rs_nximport_keys(const char *path) { nximport_keys(path); return ((int (*)(const char *))sym("nximport_keys"))(path); }

void nx_test_disk_hook(int (*f)(int, const char *)) { ((void (*)(int (*)(int, const char *)))sym("nx_test_disk_hook"))(f); }
void nx_test_tune(int which, uint64_t bytes) { ((void (*)(int, uint64_t))sym("nx_test_tune"))(which, bytes); }
uint64_t nx_test_kept(int which) { return ((uint64_t (*)(int))sym("nx_test_kept"))(which); }
static int refuses(int step, const char *path) { (void)path; return step == ST_WRITE_REMOVED ? 2 : 0; }
void rs_removed_refuses_writes(int on) { nx_test_disk_hook(on ? refuses : NULL); }
