// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/decoder_run.rs against the C it was (old_oodle.h): the same job files and the same requests given to both, with a made-up decoder of each kind in a made-up main
// (OodleLZ_Decompress, the streaming decoder, LZ5), each run in a process of its own; then the same output file, the same bytes on stdout, the same log and the same end, byte for byte. The
// decoders log every argument they get, so the calls are compared too. The room kept behind each buffer (SLACK) is not: no decoder here writes past its end. It also fails when a kind of answer was never given. Built and run by tests/test_oodle_old_c.py.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>
#define PN_HAS_RT_CONFIG 1
#include "pn_horizon.h"
#include "pn_rt_env.h"

// ---- what hle_oodle.c used of the host ----
typedef struct { const char *name; uint8_t *base; uint64_t text_end, ro_off, data_off; } module_t;
static module_t g_mod[2]; static int g_nmod;
static void *g_lz5;   // main's export LZ5_decompress_safe
static void *module_sym(module_t *m, const char *name) { (void)m; return strcmp(name, "LZ5_decompress_safe") ? NULL : g_lz5; }
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
#include "old_oodle.h"

// as engine/host/main.c calls it
static void rust_run(int late) {
    module_t *m = g_mod, *end = g_mod + g_nmod; while (m < end && strcmp(m->name, "main")) m++;
    const PnDecoderMain *decoder = m == end ? NULL : &(PnDecoderMain){{m->base, m->text_end, m->ro_off, m->data_off}, module_sym(m, "LZ5_decompress_safe")};
    pn_hz_decoder_run(decoder, late);
}
static void c_run(int late) { dm_oodle_serve_maybe(late); if (late) dm_oodle_job_maybe(); }

#define NEED(c) do { if (!(c)) { printf("line %d: %s failed (errno %d)\n", __LINE__, #c, errno); exit(2); } } while (0)
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(a) ((a)[R(sizeof(a) / sizeof *(a))])

// ---- the made-up decoders ----
// A stream is two bytes of block header, a byte that says what goes wrong, and bytes the output is made from
enum { GOOD, SHORT, NOTHING, ERROR, LONG, WIDE, ONLY_INPUT, BACKWARDS, MODES };
static void say(const char *fmt, ...) {
    char s[400]; va_list a; va_start(a, fmt); int n = vsnprintf(s, sizeof s, fmt, a); va_end(a);
    if (n > 0 && write(2, s, (size_t)n) != n) _exit(98);
}
static uint32_t sum(const uint8_t *p, int64_t n) { uint32_t h = 2166136261u; for (int64_t i = 0; i < n; i++) h = (h ^ p[i]) * 16777619u; return h; }
static int mode_of(const uint8_t *c, int64_t n) { return n > 2 ? c[2] % MODES : GOOD; }
static void make(uint8_t *r, int64_t from, int64_t n, const uint8_t *c, int64_t cl) { for (int64_t i = from; i < from + n; i++) r[i] = (uint8_t)(i * 7 + (cl ? c[i % cl] : 0)); }
static const char *kind_of(const void *p) { return !p ? "null" : (uintptr_t)p % 16 ? "odd" : "aligned"; }
static int64_t whole(const uint8_t *c, int64_t cl, uint8_t *r, int64_t rl) {   // a decoder that is one call
    switch (mode_of(c, cl)) {
        case SHORT: return rl - 1;
        case NOTHING: return 0;
        case ERROR: return -1;
        case LONG: return rl + 1;
        case WIDE: make(r, 0, rl, c, cl); return rl + ((int64_t)1 << 32);   // the right number in its low half only: LZ5, whose answer has 32 bits, is right
        default: make(r, 0, rl, c, cl); return rl;
    }
}
static int64_t fake_oodle(const void *c, int64_t cl, void *r, int64_t rl, int64_t fuzz, int64_t crc, int64_t verb, void *base, int64_t base_n, void *call, void *user, void *mem, int64_t mem_n, int64_t phase) {
    say("oodle: %s %lld (%08x) -> %s %lld, fuzz %lld crc %lld verbosity %lld, window %s %lld, callback %s %s, memory %s %lld, phase %lld\n", c ? "input" : "null", (long long)cl, sum(c, cl), kind_of(r),
        (long long)rl, (long long)fuzz, (long long)crc, (long long)verb, kind_of(base), (long long)base_n, kind_of(call), kind_of(user), kind_of(mem), (long long)mem_n, (long long)phase);
    ((uint8_t *)mem)[0] = ((uint8_t *)mem)[mem_n - 1] = 1;
    return whole(c, cl, r, rl);
}
static int32_t fake_lz5(const void *c, void *r, int32_t cl, int32_t rl) {
    say("lz5: %s %d (%08x) -> %s %d\n", c ? "input" : "null", cl, sum(c, cl), kind_of(r), rl);
    return (int32_t)whole(c, cl, r, rl);
}
// the streaming decoder has only the raw length to go by until its first input: these say what goes wrong before
enum { STEP = 97, SIZE_0 = 13, SIZE_NEG, SIZE_LARGE, SIZE_FITS, SIZE_OVER, NO_DECODER, CHUNK = 0x40000 };
static int32_t fake_size(int32_t compressor, int64_t rl) {
    int32_t n = 0x1000;
    switch (rl % STEP) { case SIZE_0: n = 0; break; case SIZE_NEG: n = -5; break; case SIZE_LARGE: n = 17 << 20; break; case SIZE_FITS: n = (16 << 20) - 64; break; case SIZE_OVER: n = (16 << 20) - 63; break; }
    say("size: compressor %d, %lld bytes: %d\n", compressor, (long long)rl, n);
    return n;
}
typedef struct { int mode, calls; } state_t;
static void *fake_create(int32_t compressor, int64_t rl, void *mem, int64_t n) {
    say("create: compressor %d, %lld bytes, memory %s %lld\n", compressor, (long long)rl, kind_of(mem), (long long)n);
    ((uint8_t *)mem)[n - 1] = 1;
    if (rl % STEP == NO_DECODER) return NULL;
    *(state_t *)mem = (state_t){-1, 0};
    return mem;
}
static void fake_destroy(void *dec) { say("destroy after %d calls\n", ((state_t *)dec)->calls); }
static int32_t fake_some(void *dec, int32_t *out, void *buf, int64_t pos, int64_t size, int64_t avail, const void *comp, int64_t comp_avail, int64_t fuzz, int64_t crc, int64_t verb, int64_t phase) {
    state_t *s = dec; if (s->mode < 0) s->mode = mode_of(comp, comp_avail);
    say("some: out %d %d %d %d, %s %lld of %lld (%lld), input %lld (%08x), fuzz %lld crc %lld verbosity %lld phase %lld\n", out[0], out[1], out[2], out[3], kind_of(buf), (long long)pos, (long long)size,
        (long long)avail, (long long)comp_avail, sum(comp, comp_avail > 64 ? 64 : comp_avail), (long long)fuzz, (long long)crc, (long long)verb, (long long)phase);
    int call = s->calls++; int64_t n = avail < CHUNK ? avail : CHUNK, used = comp_avail < 9 ? comp_avail : 9;
    out[2] = 77; out[3] = 88;
    if (s->mode == SHORT && call) return 0;
    if (s->mode == NOTHING) return 1;
    if (s->mode == ERROR) { out[0] = (int32_t)n; out[1] = (int32_t)used; return 0; }
    if (s->mode == LONG) { out[0] = (int32_t)avail + 1; return 1; }
    if (s->mode == ONLY_INPUT && !call) { out[1] = 1; return 1; }
    if (s->mode == BACKWARDS && call == 1) { out[0] = -5; out[1] = 1; return 1; }
    make(buf, pos, n, comp, used);
    out[0] = (int32_t)n; out[1] = (int32_t)used;
    return 0x100;
}

// ---- the made-up main: the search needs its strings, the code that takes their addresses and the table of functions; the functions are jumps to the ones above ----
enum { TEXT = 0x8000, RO = TEXT, HDR = RO + 0x1000, END = 0x10000, F_SIZE = 0x1000, F_CREATE = 0x1400, F_DESTROY = 0x1800, F_SOME = 0x1c00, F_WHOLE = 0x2000, F_LAST = 0x2400 };
enum { OODLE, STREAMING, LZ5, NO_NAME, NO_MAIN, MAINS };
static const char *const main_names[] = {"oodle", "streaming", "lz5", "no decoder", "no main"};
static uint8_t *mains[MAINS];
static void put32(uint8_t *b, uint32_t at, uint32_t v) { memcpy(b + at, &v, 4); }
static void refer(uint8_t *b, uint32_t at, uint32_t to) {   // adrp x3, page; add x0, x3, #offset
    uint32_t pages = (to >> 12) - (at >> 12);
    put32(b, at, 0x90000003u | (pages & 3) << 29 | (pages >> 2 & 0x7ffff) << 5); put32(b, at + 4, 0x91000060u | (to & 0xfff) << 10);
}
static void jump(uint8_t *b, uint32_t at, uintptr_t to) {
    uint64_t a = to;
#if defined(__aarch64__)
    put32(b, at, 0x58000050); put32(b, at + 4, 0xd61f0200); memcpy(b + at + 8, &a, 8);   // ldr x16, #8; br x16
#elif defined(__x86_64__)
    b[at] = 0x48; b[at + 1] = 0xb8; memcpy(b + at + 2, &a, 8); b[at + 10] = 0xff; b[at + 11] = 0xe0;   // movabs rax; jmp rax
#else
#error "a jump for this machine"
#endif
}
static uint8_t *a_main(int kind) {
    static const uint32_t starts[] = {0x100, F_SIZE, F_CREATE, F_DESTROY, F_SOME, F_WHOLE, F_LAST};
    enum { FUNCTIONS = sizeof starts / sizeof *starts };
    uint8_t *b = mmap(NULL, END, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0); NEED(b != MAP_FAILED);
    put32(b, 4, HDR - 0x40); memcpy(b + HDR - 0x40, "MOD0", 4); put32(b, HDR - 0x40 + 16, 0x40);
    memcpy(b + HDR, "\x01\x1b\x03\x3b", 4); put32(b, HDR + 8, FUNCTIONS);
    for (uint32_t i = 0; i < FUNCTIONS; i++) put32(b, HDR + 12 + 8 * i, starts[i] - HDR);
    jump(b, F_SIZE, (uintptr_t)fake_size); jump(b, F_CREATE, (uintptr_t)fake_create); jump(b, F_DESTROY, (uintptr_t)fake_destroy); jump(b, F_SOME, (uintptr_t)fake_some);
    jump(b, F_WHOLE, kind == LZ5 ? (uintptr_t)fake_lz5 : (uintptr_t)fake_oodle);
    if (kind == OODLE) { strcpy((char *)b + RO + 0x10, "OodleLZ_Decompress"); refer(b, F_WHOLE + 0x40, RO + 0x10); }
    if (kind == STREAMING) {
        strcpy((char *)b + RO + 0x40, "../oodlelzcompressors.cpp"); strcpy((char *)b + RO + 0x80, "OODLE ERROR : OodleLZ_Decompress: asked to decode Legacy compressor");
        refer(b, F_SIZE + 0x40, RO + 0x40); refer(b, F_SIZE + 0x60, RO + 0x80); refer(b, F_SOME + 0x40, RO + 0x40);
    }
    __builtin___clear_cache((char *)b, (char *)b + TEXT);
    NEED(!mprotect(b, TEXT, PROT_READ | PROT_EXEC));
    return b;
}
static void load(int kind) {
    g_mod[0] = (module_t){"sdk", NULL, 0, 0, 0}; g_nmod = 1; g_lz5 = NULL;
    if (kind == NO_MAIN) return;
    g_mod[1] = (module_t){"main", mains[kind], TEXT, RO, END}; g_nmod = 2;
    if (kind == LZ5) g_lz5 = mains[LZ5] + F_WHOLE;
}

// ---- one run ----
typedef struct { uint8_t *p; size_t n, cap; } bytes_t;
static void add(bytes_t *b, const void *p, size_t n) {
    if (b->n + n > b->cap) { b->cap = (b->n + n) * 2; NEED(b->p = realloc(b->p, b->cap)); }
    if (n) memcpy(b->p + b->n, p, n);
    b->n += n;
}
static void add32(bytes_t *b, uint32_t v) { add(b, &v, 4); }
static void add64(bytes_t *b, uint64_t v) { add(b, &v, 8); }
enum { IN_FILE, IN_PIECES, IN_HELD };                             // stdin: a file; a pipe filled in odd pieces; a pipe that stays open and empty while signals come
enum { OUT_FILE, OUT_FULL, OUT_HELD, OUT_CLOSED, OUT_CLOSED_KILLS };   // stdout: a file; a pipe that nobody empties and does not wait; one that waits while signals come; one with no reader, SIGPIPE ignored or not
typedef struct { const char *what; int kind; const char *serve, *job; const bytes_t *in, *job_file; int in_how, out_how; mode_t job_out; } case_t;
typedef struct { bytes_t log, answers, out; int status; bool has_out; } result_t;
static char g_dir[300];

static bytes_t slurp(const char *path) {
    bytes_t b = {0}; int fd = open(path, O_RDONLY);
    if (fd < 0) return b;
    static uint8_t buf[1 << 16]; ssize_t k; while ((k = read(fd, buf, sizeof buf)) > 0) add(&b, buf, (size_t)k);
    close(fd); return b;
}
static void on_abort(int s) { (void)s; _exit(99); }   // told from every other end, and no crash report per run
static void on_alarm(int s) { (void)s; }
static void on_exit_handler(void) { say("an exit handler ran\n"); }
static int out_file(const char *name) { int fd = open(name, O_WRONLY | O_CREAT | O_TRUNC, 0600); NEED(fd >= 0); return fd; }

static void child(const case_t *c, void (*run)(int), int in, int out) {
    int log = out_file("log");
    if (dup2(in, 0) != 0 || dup2(out, 1) != 1 || dup2(log, 2) != 2) _exit(97);
    if (in > 2) close(in);
    if (out > 2) close(out);
    if (log > 2) close(log);
    struct sigaction sa; memset(&sa, 0, sizeof sa); sigemptyset(&sa.sa_mask);
    sa.sa_handler = on_abort; sigaction(SIGABRT, &sa, NULL);
    sa.sa_handler = c->out_how == OUT_CLOSED_KILLS ? SIG_DFL : SIG_IGN; sigaction(SIGPIPE, &sa, NULL);
    if (c->in_how == IN_HELD || c->out_how == OUT_HELD) {
        sa.sa_handler = on_alarm; sigaction(SIGALRM, &sa, NULL);   // no SA_RESTART: a read that waits ends with EINTR
        struct itimerval t = {{0, 20000}, {0, 20000}}; setitimer(ITIMER_REAL, &t, NULL);
    }
    atexit(on_exit_handler);
    printf("text left in stdout's buffer");
    unsetenv("DM_OODLE_SERVE"); unsetenv("DM_OODLE_JOB");
    if (c->serve) setenv("DM_OODLE_SERVE", c->serve, 1);
    if (c->job) setenv("DM_OODLE_JOB", c->job, 1);
    load(c->kind);
    run(0); say("-- the SDK starts\n"); run(1); say("-- nnMain\n");
    _exit(55);
}

static void empty_dir(void) {
    DIR *d = opendir("."); NEED(d);
    for (struct dirent *e; (e = readdir(d)); ) if (strcmp(e->d_name, ".") && strcmp(e->d_name, "..") && unlink(e->d_name)) rmdir(e->d_name);
    closedir(d);
}
static int not_ours(const struct dirent *e) {   // the job too: its output's name can be cut to its own
    static const char *const ours[] = {".", "..", "in", "log", "answers"};
    for (size_t i = 0; i < sizeof ours / sizeof *ours; i++) if (!strcmp(e->d_name, ours[i])) return 0;
    return 1;
}
static result_t run_one(const case_t *c, void (*run)(int), const char *sub) {
    char path[400]; snprintf(path, sizeof path, "%s/%s", g_dir, sub); NEED(!chdir(path)); empty_dir();
    if (c->job_file) { int fd = out_file("job"); NEED(write(fd, c->job_file->p, c->job_file->n) == (ssize_t)c->job_file->n); close(fd); }
    if (c->job_out) NEED(!mkdir("job.out", c->job_out));
    int in[2] = {-1, -1}, out[2] = {-1, -1}; pid_t feeder = 0;
    fflush(stdout);
    if (c->in_how == IN_FILE) {
        int fd = out_file("in"); if (c->in) NEED(write(fd, c->in->p, c->in->n) == (ssize_t)c->in->n);
        close(fd); NEED((in[0] = open("in", O_RDONLY)) >= 0);
    } else {
        NEED(!pipe(in));
        if (c->in_how == IN_HELD) { NEED(c->in->n < 4096); NEED(write(in[1], c->in->p, c->in->n) == (ssize_t)c->in->n); }
        else {
            NEED((feeder = fork()) >= 0);
            if (!feeder) {
                signal(SIGPIPE, SIG_DFL); close(in[0]);
                for (size_t at = 0, k = 1; at < c->in->n; at += k, k = k * 3 % 4099 + 1) { if (k > c->in->n - at) k = c->in->n - at; if (write(in[1], c->in->p + at, k) != (ssize_t)k) _exit(1); if (at < 200) usleep(300); }
                _exit(0);
            }
            close(in[1]);
        }
    }
    if (c->out_how == OUT_FILE) out[1] = out_file("answers");
    else {
        NEED(!pipe(out));
        if (c->out_how == OUT_FULL) NEED(!fcntl(out[1], F_SETFL, O_NONBLOCK)); else if (c->out_how != OUT_HELD) close(out[0]);
    }
    pid_t pid = fork(); NEED(pid >= 0);
    if (!pid) {
        if (c->out_how == OUT_FULL || c->out_how == OUT_HELD) close(out[0]);
        child(c, run, in[0], out[1]);
    }
    result_t r; memset(&r, 0, sizeof r);
    close(in[0]); close(out[1]);
    NEED(waitpid(pid, &r.status, 0) == pid);
    if (c->in_how == IN_HELD) close(in[1]);
    if (feeder > 0) NEED(waitpid(feeder, NULL, 0) == feeder);
    if (c->out_how == OUT_FILE) r.answers = slurp("answers");
    else if (c->out_how == OUT_FULL || c->out_how == OUT_HELD) { static uint8_t buf[4096]; ssize_t k; while ((k = read(out[0], buf, sizeof buf)) > 0) add(&r.answers, buf, (size_t)k); close(out[0]); }
    r.log = slurp("log"); add(&r.log, "", 1);
    if (!c->job_out) {   // where the job's output is: beside it, whatever its name was cut to
        struct dirent **e; int n = scandir(".", &e, not_ours, alphasort); NEED(n >= 0);
        for (int i = 0; i < n; i++) { add(&r.out, e[i]->d_name, strlen(e[i]->d_name) + 1); bytes_t f = slurp(e[i]->d_name); add(&r.out, f.p, f.n); free(f.p); if (strcmp(e[i]->d_name, "job")) r.has_out = true; free(e[i]); }
        free(e);
    }
    return r;
}

static const char *const said[] = {"cannot open ", " is not a job file", "the job file ends early", "cannot write ", " ends early\n", "[RED] DM_OODLE_JOB: record", "records decoded with the game's OodleLZ_Decompress",
    "records decoded with the game's OodleLZDecoder_DecodeSome", "records decoded with the game's LZ5_decompress_safe", "(0 failed, 0.2 MB out)", "(0 failed, 0.8 MB out)", "request too large", "request cut short",
    "answer write failed", "[RED] DM_OODLE_SERVE: request", ", 0 failed\n", "DM_OODLE_SERVE: no main module", "DM_OODLE_JOB: no main module", "no streaming decoder to find", "-- nnMain", "[dm] DM_OODLE_SERVE: LZ5",
    "fuzz 1 ", "fuzz 0 ", "create: ", "destroy after 0", "destroy after 3", "17825856", "16777217", "oodle: null", "lz5: null"};
enum { SAID = sizeof said / sizeof *said };
static long seen[SAID], cases, differ, answers_n, outs_n;
static bool same(const bytes_t *a, const bytes_t *b) { return a->n == b->n && (!a->n || !memcmp(a->p, b->p, a->n)); }
static result_t check(const case_t *c) {   // the C's result
    result_t a = run_one(c, c_run, "c"), b = run_one(c, rust_run, "rust");
    cases++; answers_n += a.answers.n > 0; outs_n += a.has_out;
    for (int i = 0; i < SAID; i++) seen[i] += strstr((char *)a.log.p, said[i]) != NULL;
    bool answers = same(&a.answers, &b.answers);
    if (c->out_how == OUT_FULL || c->out_how == OUT_HELD) {   // how much a pipe takes is the system's: what both got out must be the same
        size_t n = a.answers.n < b.answers.n ? a.answers.n : b.answers.n; answers = n > 8 && !memcmp(a.answers.p, b.answers.p, n);
    }
    bool handlers = strstr((char *)a.log.p, "exit handler") || strstr((char *)b.log.p, "exit handler");
    if (a.status == b.status && a.has_out == b.has_out && answers && !handlers && same(&a.log, &b.log) && same(&a.out, &b.out)) { free(b.log.p); free(b.answers.p); free(b.out.p); return a; }
    if (differ++ < 5) printf("DIFF %s, %s: status %#x %#x, answers %zu %zu bytes %s, output %d %d, %zu %zu bytes %s\n--- C\n%.1500s\n--- Rust\n%.1500s\n", c->what, main_names[c->kind], (unsigned)a.status, (unsigned)b.status,
        a.answers.n, b.answers.n, answers ? "same" : "differ", a.has_out, b.has_out, a.out.n, b.out.n, same(&a.out, &b.out) ? "same" : "differ", (char *)a.log.p, (char *)b.log.p);
    return a;
}
static void done(result_t r) { free(r.log.p); free(r.answers.p); free(r.out.p); }
static void ends(const case_t *c, int status) {   // both must also end like this
    result_t r = check(c);
    if (r.status != status) { printf("%s, %s: ended with %#x, not %#x\n%s", c->what, main_names[c->kind], (unsigned)r.status, (unsigned)status, (char *)r.log.p); differ++; }
    done(r);
}
#define EXITED(n) ((n) << 8)

// ---- the streams ----
static void stream(bytes_t *b, uint32_t n, int mode) {
    static const uint8_t first[] = {0x8c, 0x8c, 0x8c, 0xcc, 0x8d}, second[] = {6, 10, 12, 0x86, 5, 11};
    uint8_t h[3]; h[0] = PICK(first); h[1] = PICK(second); h[2] = (uint8_t)(mode + MODES * R(8));
    add(b, h, n < 3 ? n : 3);
    for (uint32_t i = 3; i < n; i++) { uint8_t v = (uint8_t)rnd(); add(b, &v, 1); }
}
static uint32_t a_raw_length(void) {
    switch (R(8)) {
        case 0: return 0;
        case 1: return 1 + R(4);
        case 2: return STEP * R(40) + SIZE_0 + R(NO_DECODER - SIZE_0 + 1);
        case 3: return CHUNK - 1 + R(3);
        case 4: return 2 * CHUNK + R(9000);
        default: return R(70000);
    }
}
static uint32_t a_stream_length(void) { return R(6) ? 3 + R(300) : R(3) ? R(4) : 3 + R(40000); }
static int a_mode(int bad) { return (int)R(100) < bad ? 1 + (int)R(MODES - 1) : GOOD; }
static void record(bytes_t *b, bool job, uint32_t cl, uint32_t rl, int mode) {
    if (job) { add32(b, cl); add32(b, rl); } else { add64(b, cl); add64(b, rl); }
    stream(b, cl, mode);
}
static bytes_t header(uint32_t n) { bytes_t b = {0}; add(&b, "DMOJ", 4); add32(&b, n); return b; }

static void jobs(int kind) {
    case_t c = {"job", kind, NULL, "job", NULL, NULL, IN_FILE, OUT_FILE, 0};
    for (int round = 0; round < 40; round++) {
        uint32_t n = R(20); int bad = R(3) ? 0 : 10 + (int)R(90); bytes_t b = header(n);
        for (uint32_t i = 0; i < n; i++) { uint32_t cl = a_stream_length(), rl = a_raw_length(); record(&b, true, cl, rl, a_mode(bad)); }
        c.what = "a job"; c.job_file = &b; done(check(&c));
        size_t whole_n = b.n; b.n = R((unsigned)b.n + 1); c.what = "a job cut short"; done(check(&c)); b.n = whole_n;
        if (R(4) == 0) { b.p[R(4)] ^= 1; c.what = "no job"; ends(&c, EXITED(99)); }
        free(b.p);
    }
    // how many failures have a line, and what the last line rounds to
    bytes_t b = header(12); for (int i = 0; i < 12; i++) { add32(&b, 5); add32(&b, 1000 + (uint32_t)i); add(&b, "\x8c\x0a\x02xy", 5); }
    c.what = "twelve failures"; c.job_file = &b; ends(&c, EXITED(1)); free(b.p);
    for (uint32_t quarters = 0; quarters < 6; quarters++) {
        b = header(quarters); for (uint32_t i = 0; i < quarters; i++) { add32(&b, 5); add32(&b, 1 << 18); add(&b, "\x8c\x0a\x00xy", 5); }
        c.what = "quarters of a megabyte"; c.job_file = &b; ends(&c, 0); free(b.p);
    }
    b = header(1); add32(&b, 4); add32(&b, 0xfffffff0u); add(&b, "\x8c\x0a\x03y", 4); c.what = "a raw length near 4 GB"; c.job_file = &b; ends(&c, EXITED(1)); free(b.p);
    b = header(1); add32(&b, 50); add32(&b, 6 << 20); stream(&b, 50, GOOD); b.p[16] = 0x8c; b.p[17] = 6; c.what = "a large record"; c.job_file = &b; ends(&c, 0);
    c.what = "an output that is a folder"; c.job_out = 0700; ends(&c, EXITED(99)); c.job_out = 0;
    c.what = "a job that is not there"; c.job = "nothing here"; ends(&c, EXITED(99));
    c.what = "a job that is a folder"; c.job = "."; ends(&c, EXITED(99));
    c.what = "an empty name"; c.job = ""; ends(&c, EXITED(55));
    // a name so long that the output's is cut: ./././job
    for (int n = 1015; n <= 1026; n++) {
        char name[1100]; memset(name, 0, sizeof name); int at = 0; if (n % 2 == 0) name[at++] = '.', name[at++] = '/', name[at++] = '/';
        while (at + 3 < n) { name[at++] = '.'; name[at++] = '/'; }
        strcpy(name + at, "job"); NEED((int)strlen(name) == n);
        c.what = "a long name"; c.job = name; done(check(&c));
        strcpy(name + at, "jo\xc3\xa9"); c.what = "a long name that is not there"; done(check(&c));
    }
    c.what = "a name that is no UTF-8"; c.job = "job\xff"; done(check(&c));
    free(b.p);
}

static void sessions(int kind) {
    case_t c = {"requests", kind, "1", NULL, NULL, NULL, IN_FILE, OUT_FILE, 0};
    for (int round = 0; round < 40; round++) {
        unsigned n = R(20); int bad = R(3) ? 0 : 10 + (int)R(90); bytes_t b = {0};
        for (unsigned i = 0; i < n; i++) { uint32_t cl = a_stream_length(), rl = a_raw_length(); record(&b, false, cl, rl, a_mode(bad)); }
        c.in = &b; c.in_how = R(3) ? IN_FILE : IN_PIECES; c.what = "requests"; done(check(&c));
        if (b.n) { b.n = R((unsigned)b.n); c.what = "requests cut short"; done(check(&c)); }
        free(b.p);
    }
    c.in_how = IN_FILE;
    bytes_t b = {0}; for (int i = 0; i < 12; i++) { add64(&b, 5); add64(&b, 1000 + (uint64_t)i); add(&b, "\x8c\x0a\x02xy", 5); }
    c.what = "twelve failures"; c.in = &b; ends(&c, EXITED(1));
    c.what = "a job too"; c.job = "job"; ends(&c, EXITED(1)); c.job = NULL;
    c.what = "a switch that says 0"; c.serve = "0"; ends(&c, EXITED(1)); c.serve = ""; c.what = "an empty switch"; ends(&c, EXITED(1)); c.serve = "1"; free(b.p);
    b = (bytes_t){0}; record(&b, false, 0, 0, GOOD); record(&b, false, 0, 100, GOOD); record(&b, false, 9, 100, GOOD); record(&b, false, 0, 100, GOOD);
    c.what = "no input, before the first buffer and after it"; c.in = &b; done(check(&c)); free(b.p);
    static const uint64_t sizes[][2] = {{((uint64_t)1 << 32) + 1, 4}, {4, ((uint64_t)1 << 32) + 1}, {~(uint64_t)0, ~(uint64_t)0}, {(uint64_t)1 << 32, 4}, {4, (uint64_t)1 << 32}, {4, 0x80000000u}, {4, 0x7fffffff}};
    for (unsigned i = 0; i < sizeof sizes / sizeof *sizes; i++) {   // the first four end the session; a decoder refuses the others, if there was memory for them
        b = (bytes_t){0}; record(&b, false, 9, 50, GOOD); add64(&b, sizes[i][0]); add64(&b, sizes[i][1]); add(&b, "\x8c\x0a\x03y", 4); record(&b, false, 9, 60, GOOD);
        c.what = "a size at the limit"; c.in = &b; if (i < 4) ends(&c, EXITED(99)); else done(check(&c)); free(b.p);
    }
    b = (bytes_t){0}; record(&b, false, 9, 50, GOOD); record(&b, false, 20, 500, GOOD);
    c.in = &b; c.in_how = IN_HELD; c.what = "an interrupted wait for a request"; done(check(&c));
    b.n -= 7; c.what = "an interrupted wait for the rest of a request"; ends(&c, EXITED(99));
    b.n += 7; c.in_how = IN_FILE;
    c.out_how = OUT_CLOSED; c.what = "no reader"; ends(&c, EXITED(99));
    c.out_how = OUT_CLOSED_KILLS; c.what = "no reader, and SIGPIPE"; ends(&c, SIGPIPE); free(b.p);
    b = (bytes_t){0}; add64(&b, 9); add64(&b, 6 << 20); add(&b, "\x8c\x0a\0abcdef", 9);
    c.in = &b; c.out_how = OUT_FULL; c.what = "a full pipe"; ends(&c, EXITED(99));
    c.out_how = OUT_HELD; c.what = "an interrupted wait for room in a pipe"; ends(&c, EXITED(99));
    c.out_how = OUT_FILE; c.what = "a large answer"; ends(&c, 0); free(b.p);
}

int main(void) {
    struct rlimit none = {0, 0}; setrlimit(RLIMIT_CORE, &none);
    const char *tmp = getenv("TMPDIR");
    snprintf(g_dir, sizeof g_dir, "%s/pn_oodle.XXXXXX", tmp && *tmp ? tmp : "/tmp"); NEED(mkdtemp(g_dir)); NEED(!chdir(g_dir)); NEED(!mkdir("c", 0700)); NEED(!mkdir("rust", 0700));
    for (int k = 0; k < NO_MAIN; k++) mains[k] = a_main(k);
    for (int k = OODLE; k <= LZ5; k++) { jobs(k); sessions(k); }
    for (int k = NO_NAME; k <= NO_MAIN; k++) {
        case_t c = {"no decoder", k, NULL, "job", NULL, NULL, IN_FILE, OUT_FILE, 0}; ends(&c, EXITED(99));
        c.job = NULL; c.serve = "1"; ends(&c, EXITED(99));
        c.serve = NULL; ends(&c, EXITED(55));
    }
    static const char *const subs[] = {"c", "rust"};
    for (int i = 0; i < 2; i++) { NEED(!chdir(g_dir)); NEED(!chdir(subs[i])); empty_dir(); NEED(!chdir(g_dir)); rmdir(subs[i]); }
    NEED(!chdir("/")); rmdir(g_dir);
    int missing = 0; for (int i = 0; i < SAID; i++) if (!seen[i]) { printf("never seen: %s\n", said[i]); missing = 1; }
    printf("%ld runs of each, %ld with answers, %ld with an output file, %ld differences\n", cases, answers_n, outs_n, differ);
    return missing || differ;
}
