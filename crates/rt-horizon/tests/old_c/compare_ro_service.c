// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/ro.rs against the C it was ported from (services.h): random loads, unloads, lookups and registrations over a stand-in for loader.c's modules that
// traces what it is asked, with and without the offline EOS stand-in. engine/host/tests/t_nro.c and t_peanuts_eoswire.c have them with the real loader. Built and run by
// tests/test_services_old_c.py.
#include "services.h"
enum { NROS = 6, IMAGES = 9, CODE = 0x100 };
module_t *g_mod; int g_nmod; static module_t mods[NROS + 1];
// (the old C asks for a module_t, the Rust for what it needs of it)
static module_t *old_nro_find(const uint8_t *sha) { TRACE("<find %02x>", sha[0]); for (int i = 0; i < g_nmod; i++) if (g_mod[i].nro && !memcmp(g_mod[i].sha256, sha, 32)) return &g_mod[i]; return NULL; }
int nro_find(const uint8_t *sha, PnNro *out) {
    module_t *m = old_nro_find(sha); if (m) *out = (PnNro){m, m->name, m->base, m->init, m->fini, m->nro_size, m->loaded}; return m != NULL;
}
#define nro_find old_nro_find
#include "../../../../archive/c-reference/engine/host/hle_ro.c"
extern const hle_force_ent pn_hle_ro_force[12];

// The loader. An address in a trace is the module and the offset in it
static char stubs[8], symbols[NROS + 1][4]; static int standin;
static const char *const names[] = {"shared", "own", "BuiltDebug", "EOS_Platform_Create", "EOS_Initialize", "EOS_NotAnExport", ""};
static void init(void) { TRACE("<init>"); }
static void fini(void) { TRACE("<fini>"); }
void plat_sha256(const void *p, size_t n, uint8_t out[32]) { TRACE("<sha %zu>", n); memset(out, 0, 32); out[0] = ((const uint8_t *)p)[0x40]; out[1] = 0xab; }
int nro_refused(const uint8_t sha[32]) { TRACE("<refused %02x?>", sha[0]); return sha[0] == 7; }
int eos_standin_on(void) { TRACE("<eos?>"); return standin; }
void *nro_import_stub(const char *name) { TRACE("<stub %s>", name); return &stubs[strlen(name) % 8]; }
void *module_sym(module_t *m, const char *name) {
    int k = (int)(m - mods); if (strcmp(name, "EOS_Platform_Create")) TRACE("<sym %d %s>", k, name);   // (the old C asks a load's module twice for that one)
    if (!strcmp(name, "shared")) return &symbols[k][0];
    if (!strcmp(name, "own")) return k % 2 ? &symbols[k][1] : NULL;
    return !strcmp(name, "EOS_Platform_Create") && k == 5 ? &symbols[k][2] : NULL;
}
void *guest_sym(const char *name) { TRACE("<guest %s>", name); for (int i = 0; i < g_nmod; i++) if (g_mod[i].loaded) { void *p = module_sym(&g_mod[i], name); if (p) return p; } return NULL; }
static void *caller;   // where the lookup of the next symbol came from
void *guest_sym_next(const void *from, const char *name) { caller = (void *)from; TRACE("<next %s>", name); return strcmp(name, "shared") ? NULL : &symbols[0][3]; }
void nro_load(module_t *m) { TRACE("<load %s>", m->name); m->loaded = 1; }
void nro_unload(module_t *m) { TRACE("<unload %s>", m->name); m->loaded = 0; }
void dm_thread_service_connect(void) { TRACE("<connect>"); }

static struct {
    Result (*init)(void), (*next)(uintptr_t *, const char *), (*sym)(uintptr_t *, const char *), (*msym)(uintptr_t *, const void *, const char *), (*size)(size_t *, const void *);
    Result (*load)(void *, const void *, void *, size_t, int), (*load6)(void *, const void *, void *, size_t, int, int), (*reg)(void *, const void *); void (*runtime)(void), (*fini)(void), (*unload)(void *), (*unreg)(void *);
} t;
#define TAKE(to, name) (to) = (__typeof__(to))hook("_ZN2nn2ro" name)
static uint8_t image[IMAGES][CODE], nrr[4][0x600]; static ro_module handles[NROS + 2];
static void begin(int rust, const void *arg) {
    is_rust = rust; standin = *(const int *)arg;
    TAKE(t.init, "10InitializeEv"); TAKE(t.runtime, "20InitializeForRuntimeEv"); TAKE(t.next, "16LookupNextSymbolEPmPKc"); TAKE(t.sym, "12LookupSymbolEPmPKc"); TAKE(t.msym, "18LookupModuleSymbolEPmPKNS0_6ModuleEPKc");
    TAKE(t.size, "13GetBufferSizeEPmPKv"); TAKE(t.load, "10LoadModuleEPNS0_6ModuleEPKvPvmi"); TAKE(t.load6, "10LoadModuleEPNS0_6ModuleEPKvPvmib"); TAKE(t.fini, "8FinalizeEv"); TAKE(t.unload, "12UnloadModuleEPNS0_6ModuleE");
    TAKE(t.reg, "18RegisterModuleInfoEPNS0_16RegistrationInfoEPKv"); TAKE(t.unreg, "20UnregisterModuleInfoEPNS0_16RegistrationInfoE");
    g_mod = mods; g_nmod = NROS + 1; strcpy(mods[0].name, "main"); mods[0].loaded = 1;
    for (int k = 1; k <= NROS; k++) {
        module_t *m = &mods[k]; snprintf(m->name, sizeof m->name, "nro%d", k); m->nro = 1; m->base = (uint8_t *)0x10000; m->sha256[0] = (uint8_t)k; m->sha256[1] = 0xab; m->nro_size = k == 3 ? 99 : CODE;
        if (k != 2) { m->init = (uint64_t)(uintptr_t)init - 0x10000; m->fini = (uint64_t)(uintptr_t)fini - 0x10000; }
    }
    for (int k = 0; k < IMAGES; k++) { uint8_t *h = image[k]; if (k != 8) memcpy(h + 0x10, "NRO0", 4); h[0x40] = (uint8_t)k; *(uint32_t *)(h + 0x18) = CODE; *(uint32_t *)(h + 0x38) = 32u * (unsigned)k; }
    for (int k = 0; k < 4; k++) {   // of the refused SDK alone, of it and another, of none; and the Switch 2's header
        uint8_t *r = nrr[k]; size_t hdr = k == 3 ? 0x4c0 : 0x340; memcpy(r, "NRR0", 4); r[5] = k == 3; *(uint32_t *)(r + hdr) = 0x500; *(uint32_t *)(r + hdr + 4) = k == 2 ? 0 : k == 1 ? 2 : 1; r[0x500] = 7; r[0x520] = 1;
    }
}
static void said(Result r, uintptr_t p) {
    if (p == 0x55) TRACE(" = %x\n", r);
    else if (p - (uintptr_t)stubs < sizeof stubs) TRACE(" = %x stub %d\n", r, (int)(p - (uintptr_t)stubs));
    else TRACE(" = %x symbol %d\n", r, (int)(p - (uintptr_t)symbols));
}
static void handle_line(const ro_module *h) {
    int k = -1; for (int i = 0; i <= NROS; i++) if (h->module == &mods[i]) k = i;
    TRACE("handle: module %d%s state %u image %d buffer %p\n", k, h->module && k < 0 ? " (the stand-in)" : "", h->state, h->image ? (int)(((const uint8_t *)h->image - image[0]) / CODE) : -1, h->buffer);
}
static void random_calls(int rust, const void *arg) {
    begin(rust, arg); TRACE("%x\n", t.init()); t.runtime(); t.runtime(); t.fini(); t.unreg(NULL);
    for (int step = 0; step < 6000; step++) {
        ro_module *h = R(30) ? &handles[R(NROS + 2)] : NULL; const char *name = R(20) ? PICK(names) : NULL; uintptr_t p = 0x55, *out = R(15) ? &p : NULL; int k = R(IMAGES);
        switch (R(8)) {
            case 0: case 1: {
                const uint8_t *im = R(40) ? image[k] : NULL; TRACE("load %d ", im ? k : -1);
                Result r = R(2) ? t.load(h, im, (void *)0x123, R(3) ? 32 : 0, R(4)) : t.load6(h, im, (void *)0x456, 48, R(2), 1); TRACE(" = %x\n", r); } break;
            case 2: { ro_module made = {.module = &mods[R(NROS + 1)], .state = (unsigned)R(3)}, *u = R(4) ? h : &made; TRACE("unload "); t.unload(u); TRACE("\n"); if (u == &made) handle_line(u); } break;
            case 3: { TRACE("sym "); Result r = t.sym(out, name); said(r, p); } break;
            case 4: case 5: { TRACE("msym "); Result r = t.msym(out, h, name); said(r, p); } break;
            case 6: { size_t n = 0x77; const uint8_t *im = R(9) ? image[k] : NULL; Result r = t.size(R(9) ? &n : NULL, im); TRACE("size %x %zu\n", r, n); } break;
            case 7: { TRACE("register "); const uint8_t *n = R(20) ? nrr[R(4)] : R(2) ? image[0] : NULL; TRACE(" = %x\n", t.reg(NULL, n)); } break;
        }
        if (h) handle_line(h);
    }
}

static void next_symbol(int rust, const void *arg) {   // the lookup starts after the module the call returns to
    begin(rust, arg); uintptr_t p = 0;
    for (int i = 0; i < 45; i++) { caller = NULL; Result r = t.next(&p, i % 3 ? "shared" : "absent"); CHECK((char *)caller >= (char *)next_symbol && (char *)caller < (char *)next_symbol + 0x400, "called from here: %p", caller); TRACE(" = %x %d\n", r, r ? 0 : p == (uintptr_t)&symbols[0][3]); }
    TRACE("%x\n", t.next(&p, NULL)); TRACE("%x\n", t.next(NULL, "shared"));
}

int main(void) {
    same_table(pn_hle_ro_force, sizeof pn_hle_ro_force);
    for (int on = 0; on < 2; on++) {
        for (int k = 0; k < 4; k++) { rng = 88172645463325252ull + (uint64_t)k * 977; same_trace(on ? "with the EOS stand-in" : "without it", random_calls, &on, on ? "registered for the offline EOS stand-in" : "[RED] ro::LoadModule: nro3 is 256 bytes, nro.tsv says 99", 0); }
        same_trace("the next symbol", next_symbol, &on, "[RED] ro::LookupNextSymbol cannot find absent (first case)", 0);
    }
    return done("ro");
}
