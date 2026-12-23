// ns per recorded command, for times.py: 1000 calls of a command in a row from the start of its command memory, the best of argv[1] rounds. The commands take turns, so a slow
// moment of the device does not fall on one of them
#include <time.h>
enum { MEMORY = 1 << 20, CALLS = 1000 };
static cmd_t c;
static _Alignas(4096) uint8_t memory[MEMORY];
static uint64_t ranges[6] = {0x7000001000, 0x400, 0x7000002000, 0x200, 0x7000003000, 0x100}, handles[2] = {0x100001, 0x200002}, state[32];
static uint32_t attributes[4] = {5, 6, 7, 8};
static float viewport[4] = {0, 0, 1920, 1080};
static tex_t targets[2] = {{.magic = MAGIC('T', 'E', 'X', 0)}, {.magic = MAGIC('T', 'E', 'X', 0)}};
static const NVNtexture *colour[1] = {(const NVNtexture *)targets};
#define COMMANDS(X) \
    X("BindUniformBuffer", BindUniformBuffer, i % 5, i % 14, ranges[0], 0x400) \
    X("BindVertexBuffers, 1", BindVertexBuffers, i % 8, 1, (const void *)ranges) \
    X("BindVertexBuffers, 3", BindVertexBuffers, 0, 3, (const void *)ranges) \
    X("BindTexture", BindTexture, 4, i % 32, handles[1]) \
    X("BindTextures, 2", BindTextures, 4, i % 32, 2, handles) \
    X("BindBlendState", BindBlendState, (const void *)state) \
    X("BindDepthStencilState", BindDepthStencilState, (const void *)state) \
    X("BindVertexAttribState, 4", BindVertexAttribState, 4, (const void *)attributes) \
    X("DrawElementsInstanced", DrawElementsInstanced, 4, 1, 300 + i, ranges[2], 0, 0, 1) \
    X("DrawArrays", DrawArrays, 4, i, 3) \
    X("SetScissor", SetScissor, 0, 0, 1920, i) \
    X("SetViewports, 1", SetViewports, 0, 1, viewport) \
    X("Barrier", Barrier, 7) \
    X("UpdateUniformBuffer, 64 B", UpdateUniformBuffer, ranges[0], 0x400, 64, 64, state) \
    X("SetRenderTargets, 1 + depth", SetRenderTargets, 1, colour, NULL, (const NVNtexture *)&targets[1], NULL)
extern const nvn_impl __start_swnvn[], __stop_swnvn[];
#ifndef NEW
static int dpool_base(PnDescPools *t, const void *pool) { (void)t; (void)pool; return 0; }
#endif
static void *find(const char *name) {
#ifdef NEW
    for (int i = 0; i < PN_NVN_NAMES; i++) if (!strcmp(nvn_names[i], name)) return (void *)nvn_slot[i].call;
#else
    for (const nvn_impl *i = __start_swnvn; i < __stop_swnvn; i++) if (!strcmp(i->name, name)) return i->fn;
#endif
    die(name);
}
static double now(void) {
    struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec * 1e9 + (double)t.tv_nsec;
}
int main(int argc, char **argv) {
    if (argc < 2) return 1;
    memset(memory, 0xaa, MEMORY);   // so no page is touched first in a round
#ifdef NEW
    static const PnNvnEntries none = {(void *)1, (void *)2, (void *)3};
    rec_setup(); pn_nvn_slots_fill((const PnNvnImpl *)__start_swnvn, (size_t)(__stop_swnvn - __start_swnvn), &none, false);
#endif
    enum { COUNT = 0
#define ONE(...) + 1
        COMMANDS(ONE)
    };
    double best[COUNT]; for (int k = 0; k < COUNT; k++) best[k] = 1e9;
    for (int round = atoi(argv[1]); round--;) {
        int k = 0;
#define TIME(what, name, ...) { \
        static NVNT_nvnCommandBuffer##name call; if (!call) call = (NVNT_nvnCommandBuffer##name)find("nvnCommandBuffer" #name); \
        memset(&c, 0, sizeof c); c.recording = 2; c.begin = c.cur = memory; c.end = memory + MEMORY; double from = now(); \
        for (int i = 0; i < CALLS; i++) call((NVNcommandBuffer *)&c, __VA_ARGS__); \
        double took = (now() - from) / CALLS; if (took < best[k]) best[k] = took; k++; }
        COMMANDS(TIME)
    }
    int k = 0;
#define PRINT(what, ...) printf("%s\t%.2f\t%s\n", BUILD, best[k++], what);
    COMMANDS(PRINT)
}
