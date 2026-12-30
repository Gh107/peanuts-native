// SPDX-License-Identifier: GPL-3.0-only
// Runs one script twice, each time in a process of its own, with the old C and with its Rust: what they trace and log (standard output and error, in order) and how they
// end must be the same. For code that reads its switches once and keeps its state for the whole run (compare_host_os.c, compare_sa_hook.c).
#pragma once
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static uint64_t rng = 88172645463325252ull;
static uint64_t rnd(void) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng >> 7; }
#define TRACE(...) ((void)fprintf(stderr, __VA_ARGS__))

typedef void (*script_fn)(int rust, const void *arg);
static char *traced(script_fn script, int rust, const void *arg, long *size, int *status) {
    FILE *f = tmpfile();
    if (!f) { perror("tmpfile"); exit(2); }
    pid_t child = fork();
    if (child < 0) { perror("fork"); exit(2); }
    if (!child) {
        dup2(fileno(f), 1); dup2(fileno(f), 2);
        alarm(60);
        script(rust, arg);
        _exit(0);
    }
    if (waitpid(child, status, 0) != child) { perror("waitpid"); exit(2); }
    fseek(f, 0, SEEK_END); *size = ftell(f); rewind(f);
    char *text = malloc((size_t)*size + 1);
    if (!text || fread(text, 1, (size_t)*size, f) != (size_t)*size) { perror("trace"); exit(2); }
    text[*size] = 0; fclose(f);
    return text;
}
static int failures; static long traced_bytes;
// Both traces equal, not empty, with `must` in them ("" for none), and an end by abort only where `dies` says so. same_trace returns nothing: main answers with failures
static int trace_differs(const char *name, script_fn script, const void *arg, const char *must, int dies) {
    long size[2]; int status[2]; char *text[2];
    for (int rust = 0; rust < 2; rust++) text[rust] = traced(script, rust, arg, &size[rust], &status[rust]);
    int same = size[0] == size[1] && !memcmp(text[0], text[1], (size_t)size[0]) && status[0] == status[1];
    int ended = dies ? WIFSIGNALED(status[0]) : WIFEXITED(status[0]) && !WEXITSTATUS(status[0]);
    int differs = !same || !ended || !size[0] || !strstr(text[0], must);
    if (differs) {
        long at = 0; while (at < size[0] && at < size[1] && text[0][at] == text[1][at]) at++;
        long from = at > 200 ? at - 200 : 0;
        printf("DIFF %s: %ld and %ld bytes, status %#x and %#x, first difference at %ld\n--- C\n%.500s\n--- Rust\n%.500s\n", name, size[0], size[1], status[0], status[1], at, text[0] + from, text[1] + from);
    }
    traced_bytes += size[0];
    free(text[0]); free(text[1]);
    return differs;
}
static void same_trace(const char *name, script_fn script, const void *arg, const char *must, int dies) { failures += trace_differs(name, script, arg, must, dies); }
// For a script that looks at threads in real time, which a busy computer can hold up for a step: run again when it differs. The first difference stays in the output
__attribute__((unused)) static void same_trace_of_threads(const char *name, script_fn script, const void *arg, const char *must, int dies) {
    if (!trace_differs(name, script, arg, must, dies)) return;
    printf("AGAIN %s: it runs threads in real time\n", name);
    failures += trace_differs(name, script, arg, must, dies);
}
