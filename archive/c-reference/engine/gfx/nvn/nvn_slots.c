// NVN takeover: the bootstrap loader, and the switches of the name table and its slots (crates/rt-nvn/src/slots.rs)
#include "nvn_internal.h"
_Static_assert(sizeof(nvn_impl) == sizeof(PnNvnImpl), "the C files' implementations go to the Rust table");
int g_log;
// Call counts: only when asked for (DM_NVN_TSV_CALLS=1, or a per-frame table DM_NVN_TSV with its call rows; DM_NVN_TSV_CALLS=0 writes only the timing rows). Otherwise the
// per-frame call lines are not written (nxnative e250bb8b)
int nvn_counting(void) {
    static int v = -1;
    if (v < 0) { const char *c = pn_env_get("DM_NVN_TSV_CALLS"); v = c ? atoi(c) != 0 : pn_env_get("DM_NVN_TSV") != NULL; }
    return v;
}
extern void nvn_unimpl_entry(void);   // nvn_entry.S
extern void nvn_prof_entry(void);
extern void nvn_big_entry(void);
__attribute__((constructor)) static void nvn_init_slots(void) {
    static int done; if (done) return; done = 1;
    g_log = pn_env_get("DM_NVN_LOG") != NULL;
    rec_setup();
    unsigned long size = 0;
    const void *of = plat_table("swnvn", &size);
    PnNvnEntries entries = {(void *)nvn_unimpl_entry, (void *)nvn_big_entry, (void *)nvn_prof_entry};
    pn_nvn_slots_fill(of, of ? size / sizeof(PnNvnImpl) : 0, &entries, pn_env_get("DM_NVN_PROF") != NULL);
}
void *nvn_lookup(const char *name) {
    nvn_init_slots();
    return (void *)pn_nvn_lookup(name, nvn_counting());
}
// nvnBootstrapLoader is imported by main (defined in sdk); after it is forcibly taken over, the NVN driver in sdk is no longer referenced
HLE_FORCE("nvnBootstrapLoader", "the NVN graphics API is replaced wholesale with a host null device (Metal behind it); the SDK's NVN driver does not run",
          void *, h_nvnBootstrapLoader, const char *name) { return nvn_lookup(name); }
