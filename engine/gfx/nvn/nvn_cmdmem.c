// NVN command buffers: room for a record, the game's memory callback, copied and called command lists. The segments, and what the host lends: crates/rt-nvn/src/cmd_memory.rs
#include "nvn_internal.h"
__attribute__((weak)) int dm_ue_malloc_ue4_20(void) { return 0; }   // rt-horizon ue_malloc/heap.rs; graphics unit tests have no host allocator

// ---------- Command buffer: record into the game's command memory, perform CPU-visible side effects at submit ----------
NVN(nvnCommandBufferInitialize, NVNboolean, NVNcommandBuffer *c, NVNdevice *d) {
    memset(c, 0, sizeof(cmd_t)); CB(c)->magic = MAGIC('C', 'M', 'D', 'B'); CB(c)->dev = d; CB(c)->cb_disabled = 0; return 1;
}
NVN(nvnCommandBufferFinalize, void, NVNcommandBuffer *c) { CB(c)->magic = 0; }
NVN(nvnCommandBufferSetMemoryCallback, void, NVNcommandBuffer *c, PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC cb) { CB(c)->cb = (void *)cb; }
NVN(nvnCommandBufferSetMemoryCallbackData, void, NVNcommandBuffer *c, void *d) { CB(c)->cb_data = d; }
static int g_cs_on = -1;   // DM_NVN_CMDSTAT, -1 until read; the counts: crates/rt-nvn/src/cmd_stats.rs
static int g_cblog;   // DM_NVN_CBLOG
uint64_t dm_nvn_frame_count(void);
int cs_on(void) {
    if (g_cs_on < 0) { g_cblog = pn_env_get("DM_NVN_CBLOG") != NULL; int on = pn_env_get("DM_NVN_CMDSTAT") != NULL; pn_nvn_cs_setup(on); g_cs_on = on; }
    return g_cs_on;
}
void cs_dump(void) { if (cs_on()) pn_nvn_cs_frame(dm_nvn_frame_count()); }   // Called once per frame (at present)
static void lent(bool ok) { if (!ok) die("NVN command memory: the game's pool is empty and host-lent segments reached %u MB without being reclaimed by the game's blocks", 1024); }
NVN(nvnCommandBufferAddCommandMemory, void, NVNcommandBuffer *c, const NVNmemoryPool *p, ptrdiff_t off, size_t n) {
    const pool_t *pl = (const pool_t *)p;
    cs_on();
    if (pl && pl->mem && n >= 64) dm_guest_write_prepare(pl->mem + off, n);
    lent(pn_nvn_cmd_add(CB(c), pl, off, n, dm_nvn_frame_count(), dm_ue_malloc_ue4_20(), g_cblog));
}
NVN(nvnCommandBufferAddControlMemory, void, NVNcommandBuffer *c, void *m, size_t n) {
    (void)m;
    CB(c)->ctl_size = n;   // The host's recordings contain no control-memory entries; the entire last block remains free.
}
// A null call made by the game's command memory callback itself is a callback that added nothing. nn::gfx gives NVN one dispatcher for every command buffer, and it calls
// the out-of-command-memory handler the game set on the nn::gfx command buffer without checking it; a buffer sized for hardware commands gets none. Our records are larger,
// so the host calls the dispatcher where the hardware never would: Super Smash Bros. Ultimate's texture uploads in Adventure (256 bytes, dispatcher main+0x31be0) and
// Mario Tennis Aces' first match frame jumped to 0. The fault hook returns a branch to 0 from a call within the first 0x100 bytes of the callback this thread is in to the
// instruction after that call, and cmd_room lends a segment. A null call deeper down, or outside the callback, still crashes
static __thread uintptr_t t_cmd_cb;   // the game's command memory callback this thread is in, 0 outside it
static __thread int t_cmd_cb_null;    // the callback branched to 0 and cmd_cb_fault returned it
static int cmd_cb_fault(void *addr, int is_write, void *uc_) {   // signal handler context (crash.c)
    ucontext_t *uc = uc_;
    if (addr || is_write || PLAT_UC_PC(uc)) return 0;   // only a branch to 0, tested before the thread-locals
    uint64_t cb = t_cmd_cb, lr = PLAT_UC_LR(uc); uint32_t insn = 0;
    if (!cb || lr < cb + 4 || lr - cb > 0x100 || plat_mem_read(lr - 4, &insn, sizeof insn)) return 0;
    if ((insn & 0xFFFFFC1Fu) != 0xD63F0000u && (insn & 0xFC000000u) != 0x94000000u) return 0;   // the call before lr: BLR Xn, or BL to code that branched on to 0
    PLAT_UC_PC(uc) = lr; t_cmd_cb_null = 1; return 1;
}
static void cmd_cb_hook(void) { dm_fault_hook_register(cmd_cb_fault); }
static int cmd_cb_call(cmd_t *o, uint32_t need) {   // 1: the callback called a null function (cmd_cb_fault)
    static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, cmd_cb_hook);
    uintptr_t outer = t_cmd_cb; t_cmd_cb = (uintptr_t)o->cb; t_cmd_cb_null = 0;   // outer: a callback that records on another command buffer
    ((PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC)o->cb)((NVNcommandBuffer *)o, NVN_COMMAND_BUFFER_MEMORY_EVENT_OUT_OF_COMMAND_MEMORY, need, o->cb_data);
    int null_call = t_cmd_cb_null; t_cmd_cb = outer; t_cmd_cb_null = 0;
    static atomic_int logged;
    if (null_call && !atomic_exchange(&logged, 1)) { module_t *m = module_of(o->cb);
        LOG("[nvn] command memory: the game's memory callback %s+%#llx called a null function (no out-of-memory handler set) for %u bytes: taken as adding none, the host lends a segment (logged once)",
            m ? m->name : "?", m ? (unsigned long long)((uint8_t *)o->cb - m->base) : (unsigned long long)(uintptr_t)o->cb, need); }
    return null_call;
}
// Room for a record of need bytes with what is kept after it: the game is asked per the NVN convention to add command memory, and the host lends some when that is not enough
void cmd_room(cmd_t *o, uint32_t need) {
    for (int tries = 0, declined = 0; !o->cur || o->cur + need > o->end; tries++) {
        if (!o->cb || o->cb_disabled || tries == 2 || declined) { lent(pn_nvn_cmd_lend(o, need, dm_nvn_frame_count(), dm_ue_malloc_ue4_20())); return; }
        pn_nvn_cmd_asks(o, need, g_cblog);
        declined = cmd_cb_call(o, need);
    }
}
// Command buffer memory usage: record bytes written in this recording (accumulated across segments; the host does not use control memory, always 0); the memory callback switch is ignored.
// It used to be cur - begin: once a recording overflowed into a host segment, cur is in host memory (an address below the guest begin) and it returned 0. SMBW asks for this value after recording each material setup handle,
// and on 0 (with control memory also 0) treats the recording as empty and marks the handle invalid (from main+0x4bb6c it clears bit 0 of the material entry +0x50); later draws no longer CALL it and inherit the previous object's vertex buffers / textures:
// on the iPhone a batch of draws on odd frames of the opening course fetched vertices out of bounds, giving huge triangles and NaN (black band, black-edged glow, grey stripes). Without overflow the accumulated value equals cur - begin.
// As in NVN, the count runs from the start of the command memory the game last added (AddCommandMemory), not from BeginRecording: Fire Emblem: Three Houses adds one 16 MB chunk of a ring to its main
// command buffer and records every frame into it; its memory callback (main+0x9ca960) takes chunk start + used as the position the GPU has reached and frees the ring up to there when the frame's fence
// signals. Counted per recording, the position stayed at one frame's size (about 18 KB), the ring never freed past it, and after the first 16 MB (about 15 s) the callback waited for ring space forever
NVN(nvnCommandBufferGetCommandMemoryUsed, size_t, const NVNcommandBuffer *c) { const cmd_t *m = (const cmd_t *)c;
    return m->begin ? (size_t)m->used : 0; }
NVN(nvnCommandBufferGetControlMemoryUsed, size_t, const NVNcommandBuffer *c) { (void)c; return 0; }
NVN(nvnCommandBufferGetControlMemoryFree, size_t, const NVNcommandBuffer *c) { return ((const cmd_t *)c)->ctl_size; }
NVN(nvnCommandBufferGetControlMemorySize, size_t, const NVNcommandBuffer *c) { return ((const cmd_t *)c)->ctl_size; }
// Size and free bytes of the command memory the game last added (DRAGON QUEST XI S, Unreal Engine 4.18): as in NVN, size = used + free; free is what is left in the current segment.
// The size is the value stored at the last segment switch (crates/rt-nvn/src/cmd_memory.rs, AddCommandMemory; cmd_rooms.rs when a lent room's tail goes back), not used + free computed at the call: recording a command moves cur and used in two
// stores, so a thread reading both while another thread records saw the size drop by that command's size and come back. Super Smash Bros. Ultimate sorts objects by their command
// buffer's size (main+0x3851e80, a std::sort whose comparator calls GetCommandMemorySize) while its worker threads record into those buffers; the unguarded partition walked off the
// array's front on a size that changed mid-sort and read 0x40 + 0x10 (SIGSEGV at main+0x385201c, 19 s in, at the menus). On NVN the size changes only when memory is added
NVN(nvnCommandBufferGetCommandMemoryFree, size_t, const NVNcommandBuffer *c) { const cmd_t *m = (const cmd_t *)c; return m->cur && m->end > m->cur ? (size_t)(m->end - m->cur) : 0; }
NVN(nvnCommandBufferGetCommandMemorySize, size_t, const NVNcommandBuffer *c) { return (size_t)__atomic_load_n(&((const cmd_t *)c)->mem_size, __ATOMIC_RELAXED); }
NVN_NOPROTO(nvnCommandBufferSetCommandMemoryCallbackEnabled, void, NVNcommandBuffer *c, uint32_t on) { CB(c)->cb_disabled = !B(on); }

// ---------- Commands used by newer-SDK games (SMBW): most map onto existing record formats, the replay layer is unchanged ----------
// Singular / combined forms → plural / separate forms; state the replay layer does not have yet (conditional render, depth bounds, ...) is logged once and drawing continues (better to over-draw than to drop).

