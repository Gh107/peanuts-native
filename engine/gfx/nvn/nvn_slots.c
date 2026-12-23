// NVN takeover: the name table and its slots, the bootstrap loader, the unimplemented stub, the empty implementations, the big host stack and DM_NVN_PROF
#include "nvn_internal.h"

// ---------- Slot table, thunks, unimplemented stubs ----------
nvn_slot_t nvn_slot[NVN_NFUNC];                 // The thunk accesses it by i*16; the layout must not change
_Static_assert(sizeof(nvn_slot_t) == 16, "the trampolines are addressed in 16-byte steps");
extern void *nvn_thunk[NVN_NFUNC], *nvn_thunk_fast[NVN_NFUNC];
// Call counts (the counting trampolines, nvn_thunks.S): only when asked for (DM_NVN_TSV_CALLS=1, or a per-frame table DM_NVN_TSV with its call rows; DM_NVN_TSV_CALLS=0
// writes only the timing rows): each count is an atomic add on a cache line every recording thread shares. Otherwise the game gets the uncounted trampolines and the
// per-frame call lines are not written (nxnative e250bb8b)
int nvn_counting(void) {
    static int v = -1;
    if (v < 0) { const char *c = pn_env_get("DM_NVN_TSV_CALLS"); v = c ? atoi(c) != 0 : pn_env_get("DM_NVN_TSV") != NULL; }
    return v;
}
extern void nvn_unimpl_entry(void);
extern void nvn_prof_entry(void);
extern void nvn_big_entry(void);
void *nvn_big_real[NVN_NFUNC];            // the real implementation of functions that run on the big host stack (nvn_entry.S nvn_big_entry)
void *nvn_real[NVN_NFUNC];               // DM_NVN_PROF: the real implementation called by the timing wrapper
_Atomic uint64_t nvn_prof_ticks[NVN_NFUNC]; // DM_NVN_PROF: cumulative time of each function (cntvct counts)
static uint8_t g_unimpl_seen[NVN_NFUNC];

uint64_t nvn_unimpl_c(nvn_slot_t *slot, uint64_t x0, uint64_t x1, uint64_t x2) {
    unsigned i = (unsigned)(slot - nvn_slot);
    if (!g_unimpl_seen[i]++) LOG("[RED] NVN unimplemented function called: %s (x0=%#llx x1=%#llx x2=%#llx)", nvn_names[i], x0, x1, x2);
    return 0;
}

int g_log;
static unsigned g_nsem;                          // Number of semantic implementations (filled by nvn_init_slots)

static void implement(const char *name, void *fn) {   // (a misspelled name reports a failure and aborts at startup)
    unsigned i = 0;
    while (i < NVN_NFUNC && strcmp(nvn_names[i], name)) i++;
    if (i == NVN_NFUNC) die("NVN implementation %s is not in main's name table", name);
    // two files defining one name both link (each entry is static): the one the linker placed later would win
    if (nvn_slot[i].fn != (void *)nvn_unimpl_entry) die("NVN implementation %s is defined twice", name);
    nvn_slot[i].fn = fn;
    g_nsem++;
}
static void nvn_init_slots(void) {
    static int done; if (done) return; done = 1;
    g_log = pn_env_get("DM_NVN_LOG") != NULL;
    unsigned long sz;
    const nvn_impl *im = (const nvn_impl *)plat_table("swnvn", &sz);
    for (unsigned i = 0; i < NVN_NFUNC; i++) nvn_slot[i].fn = (void *)nvn_unimpl_entry;
    for (size_t k = 0; im && k < sz / sizeof *im; k++) implement(im[k].name, im[k].fn);
    rec_setup(implement);
}

void *nvn_lookup(const char *name) {
    nvn_init_slots();
    for (unsigned i = 0; i < NVN_NFUNC; i++)
        if (!strcmp(nvn_names[i], name)) return nvn_counting() ? nvn_thunk[i] : nvn_thunk_fast[i];
    LOG("[RED] NVN address lookup of an unknown name: %s", name ? name : "(null)");
    return NULL;
}

// nvnBootstrapLoader is imported by main (defined in sdk); after it is forcibly taken over, the NVN driver in sdk is no longer referenced
HLE_FORCE("nvnBootstrapLoader", "the NVN graphics API is replaced wholesale with a host null device (Metal behind it); the SDK's NVN driver does not run",
          void *, h_nvnBootstrapLoader, const char *name) { return nvn_lookup(name); }

// Commands that only affect GPU state / only execute on the GPU: the null device only counts them (the thunk has already counted)
static void nvn_nop(void) {}
static const char *const g_nops[] = {
    "nvnCommandBufferSetDepthBounds",   // SetPatchSize is recorded (OP_PATCH_SIZE, beside SetPrimitiveRestart)
    "nvnCommandBufferSetShaderScratchMemory",
    "nvnCommandBufferPushDebugGroupDynamic",
    "nvnCommandBufferPopDebugGroup",
    "nvnCommandBufferInsertDebugMarkerDynamic",
    "nvnCommandBufferInsertDebugMarker",   // 13 Sentinels
    "nvnCommandBufferPushDebugGroup",      // Super Mario 3D World + Bowser's Fury (NVN 53)
    "nvnCommandBufferPushDebugGroupStatic",
    "nvnCommandBufferPopDebugGroupId",
    "nvnCommandBufferInsertDebugMarkerStatic",
    "nvnCommandBufferSetComputeWorkloadPriority",
    "nvnCommandBufferSetGraphicsWorkloadPriority",
    "nvnCommandBufferBindShadingRateImage",
    "nvnCommandBufferSetShadingRatePaletteMode",
    "nvnCommandBufferShadingRateImagePalette",
    "nvnWindowFinalize",
};
__attribute__((constructor)) static void nvn_nops_register(void) {
    // Empty implementations overwrite the unimplemented stubs after the slot table is initialized
    nvn_init_slots();
    unsigned nnop = sizeof g_nops / sizeof *g_nops;
    for (unsigned k = 0; k < nnop; k++) implement(g_nops[k], (void *)nvn_nop);
    g_nsem -= nnop;
    // Implemented functions other than command recording (nvnCommandBuffer*, tens of thousands per frame, where the host only appends records) run on the big host stack: submit / present / object creation do Vulkan work, and a game thread's stack may be too small (see nvn_entry.S nvn_big_entry)
    unsigned nbig = 0;
    for (unsigned i = 0; i < NVN_NFUNC; i++)
        if (nvn_slot[i].fn != (void *)nvn_unimpl_entry && nvn_slot[i].fn != (void *)nvn_nop && strncmp(nvn_names[i], "nvnCommandBuffer", 16)) {
            nvn_big_real[i] = nvn_slot[i].fn; nvn_slot[i].fn = (void *)nvn_big_entry; nbig++;
        }
    // DM_NVN_PROF=1: implemented functions (except unimplemented stubs and present: present includes the display-link wait and is counted separately) get a timing wrapper, used to break down the time spent in the "translation layer recording phase"
    if (pn_env_get("DM_NVN_PROF"))
        for (unsigned i = 0; i < NVN_NFUNC; i++)
            if (nvn_slot[i].fn != (void *)nvn_unimpl_entry && strcmp(nvn_names[i], "nvnQueuePresentTexture")) { nvn_real[i] = nvn_slot[i].fn; nvn_slot[i].fn = (void *)nvn_prof_entry; }
    LOG("[nvn] null device: %u names, %u implemented (%u semantic + %u empty, %u of them on the large host stack), the other %u go to the red-reporting stub",
        NVN_NFUNC, g_nsem + nnop, g_nsem, nnop, nbig, NVN_NFUNC - g_nsem - nnop);
}
// Debug labels: only for NVN debugging tools, unused by the host
NVN(nvnWindowSetDebugLabel, void, NVNwindow *w, const char *s) { (void)w; (void)s; }
NVN(nvnTexturePoolSetDebugLabel, void, NVNtexturePool *p, const char *s) { (void)p; (void)s; }
NVN(nvnSamplerPoolSetDebugLabel, void, NVNsamplerPool *p, const char *s) { (void)p; (void)s; }
NVN(nvnQueueSetDebugLabel, void, NVNqueue *q, const char *s) { (void)q; (void)s; }
NVN(nvnProgramSetDebugLabel, void, NVNprogram *p, const char *s) { (void)p; (void)s; }
NVN(nvnCommandBufferSetDebugLabel, void, NVNcommandBuffer *c, const char *s) { (void)c; (void)s; }
