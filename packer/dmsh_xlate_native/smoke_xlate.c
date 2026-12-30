// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Standalone multi-threaded smoke test for desktop libdmsh_xlate.{dll,so,dylib}.
// Loads the library dynamically, resolves dmsh_xlate_main, and calls --tree-sha and --source-sha
// concurrently across 4 threads (each writing to its own log file), verifying that all threads
// succeed and return identical 16-hex-digit digests (and match optional expected values).
//
// Usage: smoke_xlate <libdmsh_xlate.{dll,so,dylib}> [expect_tree_sha] [expect_source_sha]
// Build (Windows MSVC): cl /O2 /W4 /WX /Fe:smoke_xlate.exe smoke_xlate.c
// Build (Linux/macOS):  cc -O2 -Wall -Wextra -Werror -pthread -o smoke_xlate smoke_xlate.c -ldl

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <dlfcn.h>
#include <pthread.h>
#include <unistd.h>
#endif

#define NTHREADS 4

typedef int (*xlate_main_fn)(int argc, char **argv, const char *log_path);

typedef struct {
    int id;
    xlate_main_fn fn;
    char tmp_dir[1024];
    char tree_sha[64];
    char source_sha[64];
    int tree_rc;
    int source_rc;
    int ok;
} WorkerCtx;

static int is_hex16(const char *s) {
    if (strlen(s) != 16) return 0;
    for (int i = 0; i < 16; i++) {
        char c = s[i];
        if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) return 0;
    }
    return 1;
}

static FILE *open_read_utf8(const char *path) {
#ifdef _WIN32
    wchar_t wpath[1024];
    FILE *f = NULL;
    if (MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, (int)(sizeof wpath / sizeof wpath[0])) <= 0) return NULL;
    return _wfopen_s(&f, wpath, L"rb") == 0 ? f : NULL;
#else
    return fopen(path, "rb");
#endif
}

static void remove_utf8(const char *path) {
#ifdef _WIN32
    wchar_t wpath[1024];
    if (MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, (int)(sizeof wpath / sizeof wpath[0])) > 0) {
        _wremove(wpath);
    }
#else
    remove(path);
#endif
}

static int read_first_line(const char *path, char *buf, size_t cap) {
    FILE *f = open_read_utf8(path);
    if (!f) return -1;
    size_t n = fread(buf, 1, cap - 1, f);
    fclose(f);
    buf[n] = '\0';
    while (n > 0 && (buf[n - 1] == '\n' || buf[n - 1] == '\r' || buf[n - 1] == ' ' || buf[n - 1] == '\t')) {
        buf[--n] = '\0';
    }
    return 0;
}

static void run_worker(WorkerCtx *ctx) {
    char log_tree[1152], log_src[1152];
    snprintf(log_tree, sizeof log_tree, "%s/smoke_xlate_%d_tree.log", ctx->tmp_dir, ctx->id);
    snprintf(log_src, sizeof log_src, "%s/smoke_xlate_%d_src.log", ctx->tmp_dir, ctx->id);

    char *argv_tree[1] = { "--tree-sha" };
    char *argv_src[1] = { "--source-sha" };

    ctx->tree_rc = ctx->fn(1, argv_tree, log_tree);
    ctx->source_rc = ctx->fn(1, argv_src, log_src);

    int ok_tree = (ctx->tree_rc == 0) && (read_first_line(log_tree, ctx->tree_sha, sizeof ctx->tree_sha) == 0) && is_hex16(ctx->tree_sha);
    int ok_src = (ctx->source_rc == 0) && (read_first_line(log_src, ctx->source_sha, sizeof ctx->source_sha) == 0) && is_hex16(ctx->source_sha);
    ctx->ok = ok_tree && ok_src;

    remove_utf8(log_tree);
    remove_utf8(log_src);
}

#ifdef _WIN32
static DWORD WINAPI thread_proc(LPVOID arg) {
    run_worker((WorkerCtx *)arg);
    return 0;
}

static int wide_to_utf8(const wchar_t *src, char *dst, size_t cap) {
    int n = WideCharToMultiByte(CP_UTF8, 0, src, -1, dst, (int)cap, NULL, NULL);
    return n > 0;
}
#else
static void *thread_proc(void *arg) {
    run_worker((WorkerCtx *)arg);
    return NULL;
}
#endif

#ifdef _WIN32
int wmain(int argc, wchar_t **argv) {
    if (argc < 2 || argc > 4) {
        fprintf(stderr, "usage: smoke_xlate <libdmsh_xlate.{dll,so,dylib}> [expect_tree_sha] [expect_source_sha]\n");
        return 2;
    }

    char expect_tree_buf[128], expect_src_buf[128];
    const char *expect_tree = NULL, *expect_src = NULL;
    if (argc >= 3) {
        if (!wide_to_utf8(argv[2], expect_tree_buf, sizeof expect_tree_buf)) {
            fprintf(stderr, "[RED] WideCharToMultiByte failed for expect_tree_sha\n");
            return 1;
        }
        expect_tree = expect_tree_buf;
    }
    if (argc >= 4) {
        if (!wide_to_utf8(argv[3], expect_src_buf, sizeof expect_src_buf)) {
            fprintf(stderr, "[RED] WideCharToMultiByte failed for expect_source_sha\n");
            return 1;
        }
        expect_src = expect_src_buf;
    }

    HMODULE h = LoadLibraryW(argv[1]);
    if (!h) {
        fprintf(stderr, "[RED] LoadLibraryW failed: error %lu\n", (unsigned long)GetLastError());
        return 1;
    }
    xlate_main_fn fn = (xlate_main_fn)(void *)GetProcAddress(h, "dmsh_xlate_main");
    if (!fn) {
        fprintf(stderr, "[RED] GetProcAddress(dmsh_xlate_main) failed: error %lu\n", (unsigned long)GetLastError());
        FreeLibrary(h);
        return 1;
    }

    wchar_t wtmp[512];
    char tmp_dir[1024];
    DWORD tn = GetTempPathW((DWORD)(sizeof wtmp / sizeof wtmp[0]), wtmp);
    if (tn == 0 || tn >= sizeof wtmp / sizeof wtmp[0]) {
        snprintf(tmp_dir, sizeof tmp_dir, ".");
    } else {
        if (wtmp[tn - 1] == L'\\' || wtmp[tn - 1] == L'/') wtmp[tn - 1] = L'\0';
        if (!wide_to_utf8(wtmp, tmp_dir, sizeof tmp_dir)) {
            fprintf(stderr, "[RED] WideCharToMultiByte failed for temp directory\n");
            FreeLibrary(h);
            return 1;
        }
    }
#else
int main(int argc, char **argv) {
    if (argc < 2 || argc > 4) {
        fprintf(stderr, "usage: smoke_xlate <libdmsh_xlate.{dll,so,dylib}> [expect_tree_sha] [expect_source_sha]\n");
        return 2;
    }

    const char *lib_path = argv[1];
    const char *expect_tree = argc >= 3 ? argv[2] : NULL;
    const char *expect_src = argc >= 4 ? argv[3] : NULL;

    void *h = dlopen(lib_path, RTLD_NOW);
    if (!h) {
        fprintf(stderr, "[RED] dlopen(%s) failed: %s\n", lib_path, dlerror());
        return 1;
    }
    xlate_main_fn fn = (xlate_main_fn)dlsym(h, "dmsh_xlate_main");
    if (!fn) {
        fprintf(stderr, "[RED] dlsym(dmsh_xlate_main) failed: %s\n", dlerror());
        dlclose(h);
        return 1;
    }
    const char *tmp_dir = getenv("TMPDIR");
    if (!tmp_dir || !*tmp_dir) tmp_dir = "/tmp";
#endif

    WorkerCtx ctx[NTHREADS];
    memset(ctx, 0, sizeof ctx);
    for (int i = 0; i < NTHREADS; i++) {
        ctx[i].id = i;
        ctx[i].fn = fn;
        snprintf(ctx[i].tmp_dir, sizeof ctx[i].tmp_dir, "%s", tmp_dir);
    }

    int failed = 0;
#ifdef _WIN32
    HANDLE threads[NTHREADS];
    int created = 0;
    for (int i = 0; i < NTHREADS; i++) {
        threads[i] = CreateThread(NULL, 0, thread_proc, &ctx[i], 0, NULL);
        if (!threads[i]) {
            fprintf(stderr, "[RED] CreateThread(%d) failed: error %lu\n", i, (unsigned long)GetLastError());
            failed = 1;
            break;
        }
        created++;
    }
    if (created > 0) {
        WaitForMultipleObjects((DWORD)created, threads, TRUE, INFINITE);
        for (int i = 0; i < created; i++) CloseHandle(threads[i]);
    }
    if (failed) {
        FreeLibrary(h);
        return 1;
    }
#else
    pthread_t threads[NTHREADS];
    int created = 0;
    for (int i = 0; i < NTHREADS; i++) {
        int rc = pthread_create(&threads[i], NULL, thread_proc, &ctx[i]);
        if (rc != 0) {
            fprintf(stderr, "[RED] pthread_create(%d) failed: %d\n", i, rc);
            failed = 1;
            break;
        }
        created++;
    }
    for (int i = 0; i < created; i++) pthread_join(threads[i], NULL);
    if (failed) {
        dlclose(h);
        return 1;
    }
#endif

    for (int i = 0; i < NTHREADS; i++) {
        printf("thread %d: tree_rc=%d tree=%s source_rc=%d source=%s\n",
               i, ctx[i].tree_rc, ctx[i].tree_sha, ctx[i].source_rc, ctx[i].source_sha);
        if (!ctx[i].ok) {
            fprintf(stderr, "[RED] thread %d failed\n", i);
            failed = 1;
        }
        if (strcmp(ctx[i].tree_sha, ctx[0].tree_sha) != 0) {
            fprintf(stderr, "[RED] thread %d tree digest mismatch (%s != %s)\n", i, ctx[i].tree_sha, ctx[0].tree_sha);
            failed = 1;
        }
        if (strcmp(ctx[i].source_sha, ctx[0].source_sha) != 0) {
            fprintf(stderr, "[RED] thread %d source digest mismatch (%s != %s)\n", i, ctx[i].source_sha, ctx[0].source_sha);
            failed = 1;
        }
    }
    if (expect_tree && strcmp(ctx[0].tree_sha, expect_tree) != 0) {
        fprintf(stderr, "[RED] tree digest mismatch: got %s, expected %s\n", ctx[0].tree_sha, expect_tree);
        failed = 1;
    }
    if (expect_src && strcmp(ctx[0].source_sha, expect_src) != 0) {
        fprintf(stderr, "[RED] source digest mismatch: got %s, expected %s\n", ctx[0].source_sha, expect_src);
        failed = 1;
    }

#ifdef _WIN32
    FreeLibrary(h);
#else
    dlclose(h);
#endif

    if (!failed) {
        printf("smoke_xlate: PASS (%d threads, tree=%s, source=%s)\n", NTHREADS, ctx[0].tree_sha, ctx[0].source_sha);
    }
    return failed;
}
