// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/eos.rs against the C it was ported from (old_eos.h): the same random calls to both, through the functions host_os/imports.rs and ro.rs use. Every run is a process of
// its own, since both sides keep their state for the life of the host. A handle is an address, so the first answer pairs an old one with a new one, and the pair must hold from then on.
// Built and run by tests/test_eos_old_c.py.
#include <fcntl.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
#include "old_eos.h"
#include "pn_horizon.h"
#if defined(__has_feature)
#if __has_feature(address_sanitizer)
#include <sanitizer/common_interface_defs.h>
#define REPORT_TO(fd) __sanitizer_set_report_fd((void *)(intptr_t)(fd))
#endif
#endif
#ifndef REPORT_TO
#define REPORT_TO(fd) ((void)(fd))
#endif

enum { RUNS = 150, STEPS = 800 };

enum { OLD, NEW };
#define P(x) ((uint64_t)(uintptr_t)(x))

static uint64_t rs;
static uint64_t mix(uint64_t *s) { *s ^= *s << 13; *s ^= *s >> 7; *s ^= *s << 17; return *s >> 7; }
#define R(n) ((unsigned)(mix(&rs) % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]

static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 5) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// What the runs reached, kept over all of them. A text of WHAT counts when the old side logs it
static const char *const WHAT[] = {
    "(initialized already)", "(initialized offline)", "EOS_NotConfigured (not initialized)", "EOS_Shutdown → 0, EOS_Success", "null (not initialized, or no options)", "a platform handle, offline",
    "null (no platform free)", "nothing to release", "the platform released", "nothing to complete", "completions called", "EOS_NS_Offline", "EOS_AS_Foreground", "the result's name",
    "true unless EOS_OperationWillRetry", "the status's name", "the SDK version", "null (not a live platform)", "an interface handle, offline", "0 (none offline", ", freed",
    "nothing of the stand-in's to free", ", EOS_Success\n", ", EOS_NotFound\n", ", EOS_NoConnection\n", ", EOS_InvalidParameters\n", ", EOS_NoChange\n", "(no output)", "(no object free)",
    "(a local object)", "no completion delegate", "queued: EOS_NoConnection", "queued: EOS_Success", "queued: EOS_InvalidParameters", "EOS_INVALID_NOTIFICATIONID", "a notification ID",
    "as the unimplemented stub", "[RED] EOS stand-in: ", "'s completion with EOS_NoConnection", "'s completion with EOS_Success", "'s completion with EOS_InvalidParameters",
    "EOS stand-in on (DM_EOS_STANDIN=1)", "EOS stand-in off (DM_EOS_STANDIN=0)", "EOS stand-in on: the game's modules",
};
enum { NWHAT = sizeof WHAT / sizeof *WHAT };
enum { NESTED, NESTED_TICK, DEEP, ON_RELEASED, BY_RELEASE, BY_SHUTDOWN, BOTH_PENDING, LONG_QUEUE, MORE_THAN_SHOWN, INSIDE_HANDLE, FREED_HANDLE, REUSED, CLEARED_4, CLEARED_8, TRANSFER,
       SWITCH_LATE, SILENT_ON, NSTATE };
static const char *const STATE[] = {"a call from a delegate", "a Tick from a delegate that completes calls", "a delegate three deep", "a call on a released platform", "completions a release drops",
    "completions a shutdown drops", "completions waiting for two platforms", "over 32 completions", "more completions than are logged", "an address inside a handle", "a freed object's handle",
    "an object given again", "4 bytes cleared", "8 bytes cleared", "a file transfer", "the SDK found after the first question", "a call that logs nothing"};
typedef struct { uint64_t calls, delegates, lines, what[NWHAT], state[NSTATE], row[EOS_NEXPORTS], guess[EK_SPECIAL + 1]; } reached;
static reached *seen;

// ---- one call, as both sides get it
typedef struct { uint64_t v[2]; } both;
typedef struct {
    int delegate;                       // an info a delegate got, not a call
    char name[96]; both arg[4]; int out, first;
    _Alignas(8) uint8_t buf[256];       // what the output argument points into, or the info
    uint64_t value; unsigned lines;     // the answer, and the lines logged before it
} record;
enum { MAXREC = 1024, TEXT = 1 << 18 };
static record trace[2][MAXREC]; static int ntrace[2];
static char text[2][TEXT]; static size_t ntext[2];
static unsigned nlines[2];
static int side, depth, err_read;

static void put(int s, const char *t, size_t n) {
    if (ntext[s] + n >= TEXT) { printf("the log buffer is full\n"); fflush(stdout); _exit(1); }
    memcpy(text[s] + ntext[s], t, n); ntext[s] += n; text[s][ntext[s]] = 0;
    for (size_t i = 0; i < n; i++) nlines[s] += t[i] == '\n';
}
void old_log(const char *fmt, ...) {   // dm.h's LOG
    char line[1024]; int n = snprintf(line, sizeof line, "[dm] ");
    va_list ap; va_start(ap, fmt); n += vsnprintf(line + n, sizeof line - (size_t)n, fmt, ap); va_end(ap);
    line[n++] = '\n'; put(OLD, line, (size_t)n);
}
static void new_log(void) {   // what the new side wrote to stderr since
    char b[4096]; ssize_t n;
    while ((n = read(err_read, b, sizeof b)) > 0) put(NEW, b, (size_t)n);
}

static int sdk;
int eos_sdk_in_modules(void) { return sdk; }

// ---- the handles: every place of the old side's pools with the new side's address for it
enum { NPLACE = EOS_MAX_PLATFORM * (1 + EOS_NSLOT) + EOS_MAX_OBJ };
static uint64_t pair[NPLACE]; static int given[NPLACE];   // given: pairs in the order they were made
static int npair; static uint8_t live_once[NPLACE];
static int place(uint64_t old) {   // of an old handle, -1 for anything else
    uint64_t base[] = {P(g_eos.platform), P(g_eos.ifs), P(g_eos.obj)}, size[] = {sizeof g_eos.platform, sizeof g_eos.ifs, sizeof g_eos.obj};
    for (int k = 0, first = 0; k < 3; first += (int)(size[k++] / 16)) if (old >= base[k] && old < base[k] + size[k]) return (old - base[k]) % 16 ? -1 : first + (int)((old - base[k]) / 16);
    return -1;
}
static uint64_t old_handle(int at) {
    if (at < EOS_MAX_PLATFORM) return P(g_eos.platform[at]);
    at -= EOS_MAX_PLATFORM;
    if (at < EOS_MAX_PLATFORM * EOS_NSLOT) return P(g_eos.ifs[at / EOS_NSLOT][at % EOS_NSLOT]);
    return P(g_eos.obj[at - EOS_MAX_PLATFORM * EOS_NSLOT]);
}
static int same_value(const char *name, uint64_t was, uint64_t now) {
    int at = place(was);
    if (at < 0) {
        const eos_export *e = eos_export_find(name);   // a name's address: the text counts
        int string = e && e->kind == EK_SPECIAL && (strstr(name, "_ToString") || !strcmp(name, "EOS_GetVersion"));
        if (string && was && now) return !strcmp((const char *)(uintptr_t)was, (const char *)(uintptr_t)now);
        return was == now;
    }
    if (pair[at]) return pair[at] == now;
    for (int i = 0; i < npair; i++) if (pair[given[i]] == now) return 0;   // one address for two handles
    if (!now || now % 16) return 0;
    pair[at] = now; given[npair++] = at;
    return 1;
}

// The log with every handle as its place and every string's address as "text"
static size_t plain(int s, char *out) {
    size_t n = 0; const char *t = text[s];
    while (*t) {
        const char *hex = "→ 0x"; size_t k = strlen(hex);
        if (strncmp(t, hex, k)) { out[n++] = *t++; continue; }
        char *end; uint64_t v = strtoull(t + k, &end, 16); int at = -1;
        if (s == OLD) at = place(v); else for (int i = 0; i < npair; i++) if (pair[given[i]] == v) at = given[i];
        if (at >= 0) n += (size_t)snprintf(out + n, 32, "→ handle %d", at);
        else if (!strncmp(end, ", the result's name", 19) || !strncmp(end, ", the status's name", 19) || !strncmp(end, ", the SDK version", 17)) n += (size_t)snprintf(out + n, 32, "→ text");
        else n += (size_t)snprintf(out + n, 32, "→ %#llx", (unsigned long long)v);
        t = end;
    }
    out[n] = 0;
    return n;
}

// ---- making calls
static void delegate(const void *info);
static both any_handle(void) {
    static const uint64_t foreign[] = {1, 8, 0x1000, UINT64_MAX, 1ull << 63};
    unsigned k = R(12);
    if (!k || !npair) return (both){{0, 0}};
    if (k == 1) { uint64_t v = PICK(foreign); return (both){{v, v}}; }
    int at = given[R(npair)];
    if (k < 5) at = (int)R(EOS_MAX_PLATFORM);   // a platform, live or not
    if (!pair[at]) at = given[R(npair)];
    unsigned in = R(25) ? 0 : R(16);
    seen->state[INSIDE_HANDLE] += in != 0;
    return (both){{old_handle(at) + in, pair[at] + in}};
}
static void unknown_name(char *out, size_t n) {
    static const char *const iface[] = {"Platform", "Auth", "Some", "", "P2P"};
    static const char *const call[] = {"Get", "AddNotify", "RemoveNotify", "Copy", "Create", "GetSome", "Addnotify", "", "\xc3\xa9"};
    static const char *const end[] = {"Interface", "Code", "_Release", "Release", "Thing", "", "_", "InterfaceX"};
    if (R(2)) { snprintf(out, n, "EOS_%s%s%s%s", PICK(iface), R(8) ? "_" : "", PICK(call), PICK(end)); return; }
    const char *e = PICK(eos_exports).name;
    snprintf(out, n, "%s%s", e, R(2) ? "2" : "");
    if (R(2)) out[4 + R((unsigned)strlen(out) - 3)] = 0; else if (R(2)) out[4 + R((unsigned)strlen(out) - 4)] ^= 0x20;
}
static int hoard;   // this run makes objects and hardly frees one
static void make_call(record *c, const char *name) {   // name: NULL for any
    static const char *const hot[] = {"EOS_Platform_Tick", "EOS_Platform_Tick", "EOS_Platform_Create", "EOS_Platform_Create", "EOS_Initialize", "EOS_Connect_Login", "EOS_Auth_Login",
        "EOS_SessionSearch_Find", "EOS_SessionSearch_Release", "EOS_PlayerDataStorage_ReadFile", "EOS_PlayerDataStorage_DeleteCache", "EOS_Lobby_CreateLobbySearch",
        "EOS_Platform_GetConnectInterface", "EOS_Platform_GetAuthInterface", "EOS_EResult_ToString", "EOS_EResult_IsOperationComplete", "EOS_ENetworkStatus_ToString",
        "EOS_EApplicationStatus_ToString"};
    static const char *const keep[] = {"EOS_Lobby_CreateLobbySearch", "EOS_Sessions_CreateSessionSearch", "EOS_PlayerDataStorage_WriteFile"};
    memset(c, 0, sizeof *c);
    unsigned k = hoard ? 5 + R(95) : R(100);
    if (name) snprintf(c->name, sizeof c->name, "%s", name);
    else if (k < (hoard ? 15 : 40)) snprintf(c->name, sizeof c->name, "%s", PICK(eos_exports).name);
    else if (k < 48) unknown_name(c->name, sizeof c->name);
    else if (k < 50) snprintf(c->name, sizeof c->name, "EOS_Platform_Release");
    else snprintf(c->name, sizeof c->name, "%s", hoard && k < 95 ? PICK(keep) : PICK(hot));
    if (!name && !strcmp(c->name, "EOS_Shutdown") && R(12)) snprintf(c->name, sizeof c->name, "EOS_Platform_Tick");
    for (int i = 0; i < 4; i++) c->arg[i] = any_handle();
    if (R(8) && !strncmp(c->name, "EOS_Platform_", 13) && pair[k = R(EOS_MAX_PLATFORM)]) c->arg[0] = (both){{old_handle((int)k), pair[k]}};
    if (strstr(c->name, "_ToString") || strstr(c->name, "IsOperationComplete")) { uint64_t v = R(8) ? R(24) : mix(&rs) << 7; c->arg[0] = (both){{v, v}}; }
    c->first = R(4) != 0; c->out = -1;
    memset(c->buf, 0xa5, sizeof c->buf);
    const eos_export *e = eos_export_find(c->name);
    if (e) seen->row[e - eos_exports]++; else seen->guess[eos_guess(c->name).kind]++;
    if (e && e->kind == EK_ASYNC) {
        uint64_t fn = R(12) ? P(delegate) : 0; c->arg[3] = (both){{fn, fn}};
        uint64_t data = mix(&rs) << 7 | 1; c->arg[2] = (both){{data, data}};
        if (R(8)) c->arg[1] = (both){{8, 8}};
    } else if (e && (e->kind == EK_RESULT || e->kind == EK_CREATE) && e->out < 8) {
        if (R(10)) c->out = e->kind == EK_CREATE ? 8 * (int)R(8) : (int)R(64);   // where in buf
        c->arg[e->out] = (both){{0, 0}};
    }
    if (c->out >= 0) c->arg[e->out].v[0] = 1;   // run_call puts the address there
    for (int i = 0; i < 4; i++) {
        int at = place(c->arg[i].v[OLD]);
        if (i || at < 0) continue;
        seen->state[ON_RELEASED] += at < EOS_MAX_PLATFORM * (1 + EOS_NSLOT) && at >= EOS_MAX_PLATFORM && e && e->kind == EK_ASYNC && !g_eos.live[(at - EOS_MAX_PLATFORM) / EOS_NSLOT];
        seen->state[FREED_HANDLE] += at >= EOS_MAX_PLATFORM * (1 + EOS_NSLOT) && !g_eos.used[at - EOS_MAX_PLATFORM * (1 + EOS_NSLOT)];
    }
}
static record *next(void) {
    if (ntrace[side] >= MAXREC) { printf("too many records\n"); fflush(stdout); _exit(1); }
    return &trace[side][ntrace[side]++];
}
static void run_call(const record *c) {
    record *r = next(); *r = *c;
    uint64_t regs[8] = {0};
    for (int i = 0; i < 4; i++) regs[i] = c->arg[i].v[side];
    if (c->out >= 0) regs[eos_export_find(c->name)->out] = P(r->buf + c->out);
    r->value = side == OLD ? eos_standin_call(r->name, regs, r->first) : pn_hz_eos_call(r->name, regs, r->first);
    if (side == NEW) new_log();
    r->lines = nlines[side];
}
// The game's delegate, the same for both sides. By its ClientData it calls the SDK again, up to three deep
static record nested[4096]; static int nnested;
static void delegate(const void *info) {
    if (side == NEW) new_log();
    record *r = next(); memset(r, 0, sizeof *r);
    r->delegate = 1; r->lines = nlines[side]; memcpy(r->buf, info, 256); r->value = P(info) % 16;
    uint64_t data; memcpy(&data, r->buf + 8, 8); if (!data) memcpy(&data, r->buf + 16, 8);
    if (side == OLD) { seen->delegates++; seen->state[DEEP] += depth >= 2; }
    if (depth >= 3 || data >> 20 & 3 || ntrace[side] > MAXREC - 600) return;
    depth++;
    for (unsigned i = 0; i <= (data >> 24 & 3); i++) {
        const record *c = &nested[(data >> 28) % (unsigned)nnested + i];
        int before = ntrace[side];
        run_call(c);
        if (side == OLD) { seen->state[NESTED]++; seen->state[NESTED_TICK] += !strcmp(c->name, "EOS_Platform_Tick") && ntrace[OLD] > before + 1; }
    }
    depth--;
}

static void compare(void) {
    static char a[TEXT * 2], b[TEXT * 2];
    SAME(ntrace[OLD] == ntrace[NEW], "%d and %d calls and delegates", ntrace[OLD], ntrace[NEW]);
    for (int i = 0; i < ntrace[OLD] && i < ntrace[NEW]; i++) {
        record *o = &trace[OLD][i], *n = &trace[NEW][i];
        SAME(o->delegate == n->delegate && !strcmp(o->name, n->name), "%s and %s", o->name, n->name);
        SAME(o->lines == n->lines, "%s: %u and %u lines", o->name, o->lines, n->lines);
        SAME(same_value(o->name, o->value, n->value), "%s: %#llx and %#llx", o->name, (unsigned long long)o->value, (unsigned long long)n->value);
        const eos_export *e = o->delegate ? NULL : eos_export_find(o->name);
        if (e && e->kind == EK_CREATE && o->out >= 0) {
            uint64_t was, now; memcpy(&was, o->buf + o->out, 8); memcpy(&now, n->buf + n->out, 8);
            SAME(same_value(o->name, was, now), "%s: the output %#llx and %#llx", o->name, (unsigned long long)was, (unsigned long long)now);
            int at = place(was); if (at >= 0) { seen->state[REUSED] += live_once[at]; live_once[at] = 1; }
            memset(o->buf + o->out, 0, 8); memset(n->buf + n->out, 0, 8);
        } else if (e && e->kind == EK_RESULT && o->out >= 0) seen->state[e->flags & EF_O4 ? CLEARED_4 : CLEARED_8]++;
        seen->state[TRANSFER] += e && e->kind == EK_ASYNC && e->flags & EF_RETOBJ && o->value;
        SAME(!memcmp(o->buf, n->buf, sizeof o->buf), "%s: the output or the info", o->delegate ? "a delegate" : o->name);
    }
    seen->calls += (unsigned)ntrace[OLD];
    plain(OLD, a); plain(NEW, b);
    SAME(!strcmp(a, b), "the log:\n%s---\n%s", a, b);
    seen->lines += nlines[OLD];
    if (*a) for (int i = 0; i < NWHAT; i++) seen->what[i] += strstr(a, WHAT[i]) != NULL;
    PnEosCounts c = pn_hz_eos_counts();
    SAME(c.queued == g_eos.queued && c.delivered == g_eos.delivered && c.dropped == g_eos.dropped && c.exhausted == g_eos.exhausted && c.pending == g_eos.nq,
         "counts: queued %u %llu, delivered %u %llu, dropped %u %llu, refused %u %llu, waiting %u %llu", g_eos.queued, (unsigned long long)c.queued, g_eos.delivered,
         (unsigned long long)c.delivered, g_eos.dropped, (unsigned long long)c.dropped, g_eos.exhausted, (unsigned long long)c.exhausted, g_eos.nq, (unsigned long long)c.pending);
}
static void clear(void) {
    for (int s = 0; s < 2; s++) { ntrace[s] = 0; ntext[s] = 0; text[s][0] = 0; nlines[s] = 0; }
}

static int run(int number) {
    static const char *const values[] = {NULL, NULL, NULL, "", "0", "1", "1", " 1", "\v\t 1", "+1", "01x", "2", "-1", "on", "4294967297", "99999999999999999999", "-99999999999999999999"};
    rs = 88172645463325252ull + (uint64_t)number * 0x9e3779b97f4a7c15ull;
    for (int i = 0; i < 8; i++) mix(&rs);
    const char *value = values[(unsigned)number % (sizeof values / sizeof *values)];
    if (value) setenv("DM_EOS_STANDIN", value, 1); else unsetenv("DM_EOS_STANDIN");
    hoard = number % 4 == 1;
    for (int step = 0; step < STEPS && !failed; step++) {
        clear();
        if (!R(8)) {   // the questions host_os/imports.rs and ro.rs ask
            int late = !sdk; sdk = sdk || !R(6);
            int was = eos_standin_on(), now = pn_hz_eos_on(sdk); new_log();
            seen->state[SWITCH_LATE] += late && sdk && step && was;
            SAME(was == now, "on (DM_EOS_STANDIN=%s, SDK %d): %d and %d", value ? value : "unset", sdk, was, now);
            if (!R(8)) setenv("DM_EOS_STANDIN", R(2) ? "1" : "0", 1);   // read once: nothing changes
            char name[96]; const char *ask = name;
            if (R(3)) snprintf(name, sizeof name, "%s", PICK(eos_exports).name); else unknown_name(name, sizeof name);
            if (!R(10)) name[R(4)] ^= 1;
            if (!R(20)) ask = NULL; else if (!R(20)) name[0] = 0;
            SAME((eos_is_name(ask) && eos_export_find(ask)) == pn_hz_eos_defined(ask), "%s is defined on one side only", ask ? ask : "NULL");
            compare(); clear();
        }
        int end = number % 3 == 0 && (!step || step > STEPS - 4);   // a shutdown before EOS_Initialize, and one or more at the end
        record c; make_call(&c, end ? "EOS_Shutdown" : NULL);
        nnested = 64; if (!strcmp(c.name, "EOS_Platform_Tick") || step == 0) for (int i = 0; i < nnested + 4; i++) make_call(&nested[i], NULL);
        unsigned waiting[EOS_MAX_PLATFORM] = {0}, platforms = 0, dropped = g_eos.dropped;
        for (unsigned i = 0; i < g_eos.nq; i++) if (g_eos.q[i].plat >= 0 && !waiting[g_eos.q[i].plat]++) platforms++;
        seen->state[BOTH_PENDING] += platforms > 1; seen->state[LONG_QUEUE] += g_eos.nq > 32;
        side = OLD; run_call(&c);
        side = NEW; run_call(&c);
        seen->state[BY_RELEASE] += !strcmp(c.name, "EOS_Platform_Release") && g_eos.dropped > dropped;
        seen->state[BY_SHUTDOWN] += !strcmp(c.name, "EOS_Shutdown") && g_eos.dropped > dropped;
        seen->state[SILENT_ON] += !c.first && !nlines[OLD];
        compare();
    }
    seen->state[MORE_THAN_SHOWN] += g_eos.delivered > 16;
    free(g_eos.q);
    if (failed) printf("run %d: %d differences\n", number, failed);
    return failed != 0;
}

int main(void) {
    seen = mmap(NULL, sizeof *seen, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANON, -1, 0);
    if (seen == MAP_FAILED) return 1;
    int bad = 0;
    for (int i = 0; i < RUNS && bad < 3; i++) {
        fflush(stdout);
        pid_t child = fork();
        if (child < 0) { perror("fork"); return 1; }
        if (!child) {
            int fd[2], report = dup(2);
            if (pipe(fd) || fcntl(fd[0], F_SETFL, O_NONBLOCK) || dup2(fd[1], 2) < 0) _exit(1);
            REPORT_TO(report); err_read = fd[0];
            alarm(60);   // a delegate called with the lock held waits for ever
            int r = run(i); fflush(stdout); _exit(r);
        }
        int status = 0; waitpid(child, &status, 0);
        if (status) { printf("run %d ended with status %#x\n", i, status); bad++; }
    }
    if (bad) return 1;
    int missing = 0;
    for (int i = 0; i < NWHAT; i++) if (!seen->what[i]) { printf("never logged: %s\n", WHAT[i]); missing++; }
    for (int i = 0; i < NSTATE; i++) if (!seen->state[i]) { printf("never reached: %s\n", STATE[i]); missing++; }
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) if (!seen->row[i]) { printf("never called: %s\n", eos_exports[i].name); missing++; }
    static const int guesses[] = {EK_STUB, EK_ZERO, EK_RELEASE, EK_RESULT, EK_NOTIFY, EK_GETIF};
    for (unsigned i = 0; i < sizeof guesses / sizeof *guesses; i++) if (!seen->guess[guesses[i]]) { printf("never guessed: family %d\n", guesses[i]); missing++; }
    if (seen->calls < 100000) { printf("only %llu calls\n", (unsigned long long)seen->calls); missing++; }
    printf("EOS stand-in: %llu calls and delegates (%llu delegates, %llu from inside one), %llu log lines, %d runs: the same as the old C\n", (unsigned long long)seen->calls,
           (unsigned long long)seen->delegates, (unsigned long long)seen->state[NESTED], (unsigned long long)seen->lines, RUNS);
    return missing != 0;
}
