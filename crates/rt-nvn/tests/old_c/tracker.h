#ifdef NEW
#include "nvn_dirty.h"
#endif
// What nvn_dirty.c is built with: its switches, the host's hooks, and an mprotect that is a part of the sum and can fail (link: --wrap=mprotect). The includer has num, below and LOG
// ---- switches: NAME=value;NAME=value
static const char *switches;
#define pn_env_get switch_of
static const char *switch_of(const char *name) {
    static char found[16][64]; static int used; size_t n = strlen(name);
    for (const char *s = switches; s && *s; s = strchr(s, ';') ? strchr(s, ';') + 1 : NULL)
        if (!strncmp(s, name, n) && s[n] == '=') { char *to = found[used++ % 16]; snprintf(to, 64, "%.*s", (int)strcspn(s + n + 1, ";"), s + n + 1); return to; }
    return NULL;
}

#ifdef NEW
// the crate's own store has them; a fault's run was 1 MB in the old C
static void tell_switches(void) {
    static const char *const names[] = {"DM_DIRTY_BLOCK_AT", "DM_DIRTY_BLOCK_KB", "DM_DIRTY_FAULT_RUN_KB"};
    for (int i = 0; i < 3; i++) { const char *value = switch_of(names[i]); rust_switch(names[i], value ? value : i == 2 ? "1024" : NULL); }
}
#endif

// ---- the host
typedef struct { char name[16]; uint8_t *base; } module_t;
static module_t *module_of(const void *p) { (void)p; return NULL; }
typedef struct { uint32_t numer, denom; } plat_timebase_t;
static void plat_timebase(plat_timebase_t *t) { t->numer = 1; t->denom = 1; }
static uint64_t plat_abs_time(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
static int (*fault_hook)(void *, int, void *); static void (*prepare)(void *, size_t); static void (*explain_hook)(void *);
static void dm_fault_hook_register(int (*fn)(void *addr, int is_write, void *uc)) { fault_hook = fn; }
static void dm_guest_write_prep_register(void (*fn)(void *addr, size_t len)) { prepare = fn; }
static void dm_fault_explain_register(void (*fn)(void *)) { explain_hook = fn; }
static int skip; int vka_dirty_chunk_skip(void) { return skip; }

// ---- mprotect: 1 fails without an effect, 2 after its first page
static int fail; static uint64_t calls;
int __wrap_mprotect(void *a, size_t n, int prot) {
    num((uint64_t)(uintptr_t)a); num(n); num((uint64_t)prot); calls++;
    if (fail && below(2)) {
        if (fail == 2 && n > 4096) syscall(SYS_mprotect, a, 4096, prot);
        errno = ENOMEM; return -1;
    }
    return (int)syscall(SYS_mprotect, a, n, prot);
}
