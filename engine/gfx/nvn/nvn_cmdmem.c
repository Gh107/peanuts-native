// NVN command buffers: room for a record, the game's memory callback, copied and called command lists. The segments, and what the host lends: crates/rt-nvn/src/cmd_memory.rs
#include "nvn_internal.h"
__attribute__((weak)) int dm_ue_malloc_ue4_20(void) { return 0; }   // hle_uemalloc.c; graphics unit tests have no host allocator

// ---------- Command buffer: record into the game's command memory, perform CPU-visible side effects at submit ----------
// After every record but the END a segment keeps room for one JUMP (OP_RESERVE; cmd_memory.rs has the why)
NVN(nvnCommandBufferInitialize, NVNboolean, NVNcommandBuffer *c, NVNdevice *d) {
    memset(c, 0, sizeof(cmd_t)); CB(c)->magic = MAGIC('C', 'M', 'D', 'B'); CB(c)->dev = d; CB(c)->cb_disabled = 0; return 1;
}
NVN(nvnCommandBufferFinalize, void, NVNcommandBuffer *c) { CB(c)->magic = 0; }
NVN(nvnCommandBufferSetMemoryCallback, void, NVNcommandBuffer *c, PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC cb) { CB(c)->cb = (void *)cb; }
NVN(nvnCommandBufferSetMemoryCallbackData, void, NVNcommandBuffer *c, void *d) { CB(c)->cb_data = d; }
int g_cs_on = -1;   // DM_NVN_CMDSTAT, -1 until read (put_hdr in nvn_internal.h reads it); the counts: crates/rt-nvn/src/cmd_stats.rs
static int g_cblog;   // DM_NVN_CBLOG
uint64_t dm_nvn_frame_count(void);
static int cs_on(void) {
    if (g_cs_on < 0) { g_cblog = pn_env_get("DM_NVN_CBLOG") != NULL; int on = pn_env_get("DM_NVN_CMDSTAT") != NULL; pn_nvn_cs_setup(on); g_cs_on = on; }
    return g_cs_on;
}
void cs_op(uint32_t op, uint32_t size) { if (cs_on()) pn_nvn_cs_op(op, size); }
void cs_dump(void) { if (cs_on()) pn_nvn_cs_frame(dm_nvn_frame_count()); }   // Called once per frame (at present)
static __thread PnNvnCmdRooms t_rooms;
static void lent(bool ok) { if (!ok) die("NVN command memory: the game's pool is empty and host-lent segments reached %u MB without being reclaimed by the game's blocks", 1024); }
NVN(nvnCommandBufferAddCommandMemory, void, NVNcommandBuffer *c, const NVNmemoryPool *p, ptrdiff_t off, size_t n) {
    const pool_t *pl = (const pool_t *)p;
    cs_on();
    if (pl && pl->mem && n >= 64) dm_guest_write_prepare(pl->mem + off, n);
    lent(pn_nvn_cmd_add(CB(c), &t_rooms, pl, off, n, dm_nvn_frame_count(), dm_ue_malloc_ue4_20(), g_cblog));
}
NVN(nvnCommandBufferAddControlMemory, void, NVNcommandBuffer *c, void *m, size_t n) {
    (void)m;
    CB(c)->ctl_size = n;   // The host's recordings contain no control-memory entries; the entire last block remains free.
}
// A null call made by the game's command memory callback itself is a callback that added nothing. nn::gfx gives NVN one dispatcher for every command buffer, and it calls
// the out-of-command-memory handler the game set on the nn::gfx command buffer without checking it; a buffer sized for hardware commands gets none. Our records are larger,
// so the host calls the dispatcher where the hardware never would: Super Smash Bros. Ultimate's texture uploads in Adventure (256 bytes, dispatcher main+0x31be0) and
// Mario Tennis Aces' first match frame jumped to 0. The fault hook returns a branch to 0 from a call within the first 0x100 bytes of the callback this thread is in to the
// instruction after that call, and cmd_alloc_keep lends a segment. A null call deeper down, or outside the callback, still crashes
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
static __attribute__((noinline)) void cmd_room(cmd_t *o, uint32_t need) {
    for (int tries = 0, declined = 0; !o->cur || o->cur + need > o->end; tries++) {
        if (!o->cb || o->cb_disabled || tries == 2 || declined) { lent(pn_nvn_cmd_lend(o, &t_rooms, need, dm_nvn_frame_count(), dm_ue_malloc_ue4_20())); return; }
        pn_nvn_cmd_asks(o, need, g_cblog);
        declined = cmd_cb_call(o, need);
    }
}
// Space for one record, with `keep` bytes after it (OP_RESERVE, 0 for the END). Every recorded command comes through here
uint8_t *cmd_alloc_keep(cmd_t *o, uint32_t size, uint32_t keep) {
    size = (size + 7) & ~7u;
    int counted = cs_on();
    if (!o->cur || o->cur + size + keep > o->end) cmd_room(o, size + keep);
    if (counted) pn_nvn_cs_record(size);
    uint8_t *p = o->cur; o->cur += size; o->used += size; put_hdr(p, 0, size);
    if (o->recording == 2) { o->begin = p; o->recording = 1; }   // The recording's first record is its handle
    return p;
}
// A recording starts with its first command, as in NVN: no BEGIN record, so an empty recording takes only its END. Games size command memory by GetCommandMemoryUsed
// (nvn_obj.h draw_rec): Breath of the Wild sums one scratch recording per mesh and per shape and render pass into each model's prerecorded commands, and with an
// 8-byte BEGIN on each of several hundred recordings a model came out a 4 KB page over its resource size table entry
NVN(nvnCommandBufferBeginRecording, void, NVNcommandBuffer *c) {
    cmd_t *o = CB(c);
    if (o->recording) LOG("[RED] BeginRecording re-entered");
    o->recording = 2;   // 2: recording, no command yet (cmd_alloc sets begin)
}
NVN(nvnCommandBufferEndRecording, NVNcommandHandle, NVNcommandBuffer *c) {
    cmd_t *o = CB(c);
    uint8_t *p = cmd_alloc_keep(o, 8, 0); put_hdr(p, OP_END, 8);   // nothing follows: the END may take the segment's last bytes
    o->recording = 0;
    pn_nvn_cmd_end(o, &t_rooms);   // #807, a room's tail after the END goes back
    return (NVNcommandHandle)o->begin;
}
NVN(nvnCommandBufferIsRecording, NVNboolean, const NVNcommandBuffer *c) { return ((const cmd_t *)c)->recording != 0; }
static void cmd_copy_list(cmd_t *o, const uint8_t *s) {
    PnNvnCmdSource from = {s, 0};
    for (uint32_t n; (n = pn_nvn_cmd_next(&from, dm_guest_unmapped)); from.at += n) memcpy(cmd_alloc(o, n), from.at, n);
}
NVN(nvnCommandBufferCopyCommands, void, NVNcommandBuffer *c, int n, const NVNcommandHandle *h) {
    for (int i = 0; i < n; i++) cmd_copy_list(CB(c), (const uint8_t *)(uintptr_t)h[i]);
}
static void cmd_call_lists(NVNcommandBuffer *c, int n, const NVNcommandHandle *h) {   // CallCommands: the source stays the game's until the GPU is done with it
    for (int i = 0; i < n; i++) { uint8_t *p = cmd_alloc(CB(c), 16); put_hdr(p, OP_CALL, 16); memcpy(p + 8, &h[i], 8); }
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

NVN(nvnCommandBufferCallCommands, void, NVNcommandBuffer *c, int n, const NVNcommandHandle *h) { cmd_call_lists(c, n, h); }   // a CALL; CopyCommands copies (cmd_copy_list)
