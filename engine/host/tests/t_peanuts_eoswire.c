// The offline EOS stand-in's wiring in the host, with the real hle.c (named stubs, unimpl_c), loader.c (nro_import_stub, the refused rows), hle_ro.c (nn::ro) and
// hle_eos.c (the switch, the lock, the log); t_eos_standin.c drives eos_standin.h alone, t_peanuts_nroarena.c the detection from nro.tsv. Each case runs in a child of its own,
// since hle_eos.c reads DM_EOS_STANDIN once:
//   1. no switch: an EOS_* stub bound before the modules were known answers 0 until the game's modules include the SDK, then the stand-in's answer (hle.c asks at the call);
//   2. a name from an nn::ro lookup is the game's buffer, which it reuses: the stub keeps its own copy (the stand-in's answer and the stub hash are the first name's);
//   3. the stand-in's module defines the SDK's exports only: a lookup of an EOS_* name the SDK does not export fails, as on Horizon;
//   4. DM_EOS_STANDIN=0: the old refused-load path (the stub answers 0, RegisterModuleInfo and LoadModule fail);
//   5. DM_EOS_STANDIN=1: on for a game without the SDK.
// make GAME=<id> peanuts-eoswire (part of peanuts-host). No game files.
#define _GNU_SOURCE   // dladdr (hle.c) on glibc
#include "../hle.h"
#undef dm_slot_get   // the guest slots are read with arm64 code (plat.h); no guest runs here
#define dm_slot_get(s) NULL
#include "../hle.c"
#include "../loader.c"
#include "../hle_ro.c"
#include <assert.h>
#include <sys/wait.h>
#include <unistd.h>

struct dm_flags g_flag;
uint64_t unimpl_stubs[MAX_STUB];
uint64_t now_ns(void) { return 0; }
uint64_t guest_ns(void) { return 0; }
uint64_t guest_ticks(void) { return 0; }
void guest_clock_read_wait(void) {}
void hlecount_seal(void) {}
void *hlecount_wrap(const char *kind, const char *name, void *fn) { (void)kind; (void)name; return fn; }
int svc_nro_deactivate(module_t *m) { m->loaded = 0; return 1; }
void dm_thread_service_connect(void) {}
void thr_svc_enter(uint64_t *r, uint64_t a) { (void)r; (void)a; }
void thr_svc_leave(void) {}
void dm_spin_wait(uint64_t r, uint64_t a) { (void)r; (void)a; }
uint64_t svc_dispatch(int n, uint64_t *r, uint64_t a) { (void)n; (void)r; (void)a; return 0; }
int dm_host_has_pac(void) { return 1; }
void *vka_guest_import(const char *name) { (void)name; return NULL; }
const void *plat_table(const char *name, unsigned long *size) { (void)name; *size = 0; return NULL; }
void plat_slots_init(void) {}
uint64_t plat_slot_key_entry(unsigned slot) { return 8ull * slot; }
void plat_slot_check(uint64_t k18_entry) { (void)k18_entry; }
void plat_icache_invalidate(void *p, size_t len) { (void)p; (void)len; }
void plat_sha256_init(plat_sha256_t *c) { (void)c; }
void plat_sha256_update(plat_sha256_t *c, const void *p, size_t n) { (void)c; (void)p; (void)n; }
void plat_sha256_final(uint8_t out[32], plat_sha256_t *c) { (void)c; memset(out, 0, 32); }
void plat_sha256(const void *p, size_t n, uint8_t out[32]) { (void)p; (void)n; memset(out, 0, 32); }   // every image hashes to zeros here: the refused row below is that hash
void *plat_mem_reserve_shared(size_t size) { (void)size; return NULL; }

static int checks, failed;
#define CHECK(c, ...) do { checks++; if (!(c)) { failed++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } else { printf("ok   "); printf(__VA_ARGS__); printf("\n"); } } while (0)

static module_t g_main_mod;   // the module whose imports bind at load (resolve_import's caller): its names are its string table's
static unsigned stub_of(uint64_t addr) { return (unsigned)(((uint64_t *)(uintptr_t)addr) - unimpl_stubs); }
static uint64_t call_stub(uint64_t addr, uint64_t x0) { uint64_t r[8] = {x0}; return unimpl_c(stub_of(addr), r); }

// The refused EOS SDK, as the game hands nn::ro its bytes and its NRR
static uint8_t sdk_image[0x100], nrr[0x380];
static void refused_sdk(void) {
    memcpy(sdk_image + 0x10, "NRO0", 4); *(uint32_t *)(sdk_image + 0x18) = sizeof sdk_image;
    memset(g_refused[0], 0, 32); g_nrefused = 1;
    memcpy(nrr, "NRR0", 4); *(uint32_t *)(nrr + 0x340) = 0x350; *(uint32_t *)(nrr + 0x344) = 1;   // one hash, the refused one (zeros)
}

static int case_default(void) {
    refused_sdk();
    // 1. main's imports bind before nro.tsv is read: the stub is an EOS_* stub whatever the modules, and the call decides
    uint64_t ns = resolve_import(&g_main_mod, "EOS_Platform_GetNetworkStatus");
    CHECK(call_stub(ns, 0) == 0 && !eos_standin_on(), "before the modules are known (no SDK): an EOS_* stub answers 0, as the unimplemented stub");
    g_eos_sdk = 1;   // preload_nros found the SDK (t_peanuts_nroarena checks how)
    CHECK(eos_standin_on() && call_stub(ns, 0) == EOS_NS_Offline, "the game's modules include the SDK: the same stub, bound earlier, now answers EOS_NS_Offline");
    uint64_t other = resolve_import(&g_main_mod, "nnSomethingElse");
    CHECK(call_stub(other, 0) == 0, "a stub of another name is not the stand-in's");

    // 3. nn::ro with the stand-in on: the NRR registers, the load succeeds without loading anything, the SDK's exports are its stubs, nothing else is defined in it
    ro_module eh = {0}; uintptr_t p = 0;
    CHECK(h_ro_RegisterModuleInfo(NULL, nrr) == 0, "RegisterModuleInfo of the SDK's NRR succeeds");
    CHECK(h_ro_LoadModule(&eh, sdk_image, NULL, 0, 1) == 0 && eh.module == &g_eos_module && eh.state == 1, "LoadModule of the refused SDK succeeds: the handle names the stand-in");
    CHECK(h_ro_LookupModuleSymbol(&p, &eh, "EOS_Platform_Create") == 0 && p, "LookupModuleSymbol EOS_Platform_Create: a stub");
    uint64_t plat_create = p;
    CHECK(h_ro_LookupModuleSymbol(&p, &eh, "EOS_NotAnExport") != 0, "LookupModuleSymbol of an EOS_* name the SDK does not export fails, as on Horizon");
    CHECK(h_ro_LookupSymbol(&p, "EOS_NotAnExport") != 0, "so does LookupSymbol");
    CHECK(h_ro_LookupModuleSymbol(&p, &eh, "nnMain") != 0, "a name that is not EOS_* fails");
    CHECK(h_ro_LookupSymbol(&p, "EOS_Initialize") == 0 && p, "LookupSymbol of an export: a stub");
    CHECK(call_stub(p, 0) == EOS_R_Success, "EOS_Initialize through it: EOS_Success");
    uint64_t opts[4] = {1};
    uint64_t plat = call_stub(plat_create, (uint64_t)(uintptr_t)opts);
    CHECK(plat != 0, "EOS_Platform_Create through the looked-up stub: a platform");

    // 2. the game's buffer for the name, reused for the next lookup: the first stub still answers as the first name, and the hash finds each name's own stub
    char buf[64];
    strcpy(buf, "EOS_EResult_IsOperationComplete");
    CHECK(h_ro_LookupModuleSymbol(&p, &eh, buf) == 0, "LookupModuleSymbol EOS_EResult_IsOperationComplete from the game's buffer");
    uint64_t first = p;
    strcpy(buf, "EOS_Platform_GetApplicationStatus");   // the game reuses the buffer
    CHECK(call_stub(first, EOS_R_OperationWillRetry) == 0, "the first stub answers as EOS_EResult_IsOperationComplete(EOS_OperationWillRetry) = 0, not as the buffer's new name");
    CHECK(h_ro_LookupModuleSymbol(&p, &eh, buf) == 0 && p != first, "the buffer's new name gets a stub of its own");
    CHECK(call_stub(p, 0) == EOS_AS_Foreground, "which answers EOS_AS_Foreground");
    memset(buf, 'x', sizeof buf - 1); buf[sizeof buf - 1] = 0;
    CHECK(nro_import_stub("EOS_EResult_IsOperationComplete") == (void *)(uintptr_t)first, "the stub hash still finds the first name's stub after the buffer changed");
    CHECK(nro_import_stub("EOS_Platform_GetApplicationStatus") == (void *)(uintptr_t)p, "and the second's");
    h_ro_UnloadModule(&eh);
    CHECK(h_ro_LookupSymbol(&p, "EOS_Initialize") != 0, "unloaded: the SDK's names are gone from LookupSymbol");
    return failed != 0;
}

static int case_off(void) {   // 4. DM_EOS_STANDIN=0, a game whose modules include the SDK: as before the stand-in
    refused_sdk(); g_eos_sdk = 1;
    uint64_t ns = resolve_import(&g_main_mod, "EOS_Platform_GetNetworkStatus"), create = resolve_import(&g_main_mod, "EOS_Platform_Create");
    uint64_t opts[4] = {1};
    CHECK(!eos_standin_on(), "DM_EOS_STANDIN=0: the stand-in is off though the modules include the SDK");
    CHECK(call_stub(ns, 0) == 0 && call_stub(create, (uint64_t)(uintptr_t)opts) == 0, "every EOS_* stub returns 0 (no platform), as the unimplemented stub");
    ro_module eh = {0}; uintptr_t p = 0;
    CHECK(h_ro_RegisterModuleInfo(NULL, nrr) != 0, "RegisterModuleInfo of an NRR of only the refused SDK fails, as before");
    CHECK(h_ro_LoadModule(&eh, sdk_image, NULL, 0, 1) != 0 && !eh.module, "LoadModule of the refused SDK fails");
    CHECK(h_ro_LookupSymbol(&p, "EOS_Initialize") != 0, "LookupSymbol of an EOS_* name fails");
    return failed != 0;
}

static int case_on(void) {   // 5. DM_EOS_STANDIN=1, a game without the SDK
    uint64_t ns = resolve_import(&g_main_mod, "EOS_Platform_GetNetworkStatus");
    CHECK(!eos_sdk_in_modules() && eos_standin_on() && call_stub(ns, 0) == EOS_NS_Offline, "DM_EOS_STANDIN=1: the stand-in answers for a game without the SDK");
    return failed != 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 1) {
        if (!strcmp(argv[1], "default")) return case_default();
        if (!strcmp(argv[1], "off")) return case_off();
        if (!strcmp(argv[1], "on")) return case_on();
        return 2;
    }
    static const char *modes[][2] = {{"default", NULL}, {"off", "0"}, {"on", "1"}};
    for (int i = 0; i < 3; i++) {
        pid_t c = fork();
        if (!c) {
            if (modes[i][1]) setenv("DM_EOS_STANDIN", modes[i][1], 1); else unsetenv("DM_EOS_STANDIN");
            execl(argv[0], argv[0], modes[i][0], (char *)NULL); _exit(127);
        }
        int st = 0; waitpid(c, &st, 0);
        CHECK(WIFEXITED(st) && !WEXITSTATUS(st), "the %s case passed (status %#x)", modes[i][0], st);
    }
    printf(failed ? "%d of %d checks FAILED\n" : "all %2$d checks passed\n", failed, checks);
    return failed != 0;
}
