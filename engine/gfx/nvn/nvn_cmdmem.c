// NVN command buffers: command memory, host-lent segments, command arena rooms, the memory callback, copied and called command lists
#include "nvn_internal.h"
__attribute__((weak)) int dm_ue_malloc_ue4_20(void) { return 0; }   // hle_uemalloc.c; graphics unit tests have no host allocator

// ---------- Command buffer: record into the game's command memory, perform CPU-visible side effects at submit ----------
// Room kept at the segment end after every record but the END: one JUMP. The END needs none (nothing follows it), and every other record is at least 16 bytes, so a JUMP
// only ever stands where a record was to go: linking never writes past the bytes the recording takes in one piece, which is what GetCommandMemoryUsed reports and games size
// command memory by. Tears of the Kingdom (GitHub issue #61) gives each model's prerecorded lists fixed slots of the size a recording of that list measured, slot k at
// base + size × k, and passes AddCommandMemory max(size, 512) (main+0xbb120). With 24 bytes kept for "a JUMP or an END", a 496-byte list's END did not fit in 512,
// went to a host segment, and the 16-byte JUMP at 488 reached 8 bytes into the next slot; recording that slot wrote its first record over the JUMP's target, and the
// replay jumped to 0x1000000003 (that CALL record's header) after 8 to 30 minutes of play

NVN(nvnCommandBufferInitialize, NVNboolean, NVNcommandBuffer *c, NVNdevice *d) {
    memset(c, 0, sizeof(cmd_t)); CB(c)->magic = MAGIC('C', 'M', 'D', 'B'); CB(c)->dev = d; CB(c)->cb_disabled = 0; return 1;
}
NVN(nvnCommandBufferFinalize, void, NVNcommandBuffer *c) { CB(c)->magic = 0; }
NVN(nvnCommandBufferSetMemoryCallback, void, NVNcommandBuffer *c, PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC cb) { CB(c)->cb = cb; }
NVN(nvnCommandBufferSetMemoryCallbackData, void, NVNcommandBuffer *c, void *d) { CB(c)->cb_data = d; }
static uint8_t *align8(uint8_t *p) { return (uint8_t *)(((uintptr_t)p + 7) & ~(uintptr_t)7); }
// Diagnostic DM_NVN_CMDSTAT=1: every 300 frames log one line of command recording usage -- how many bytes / records were recorded per frame, how large a command memory segment the game gives each time, how many out-of-memory callbacks per frame, how many host-supplied segments,
// and the count and bytes of each command type (to find "how much larger our records are than real-device commands"). Counts only; does not change recording / replay
static struct { uint64_t bytes, recs, grants, grant_bytes, grant_min, grant_max, cbs, hostseg, op_n[64], op_b[64], frame0, waste; } g_cs;
int g_cs_on = -1;   // DM_NVN_CMDSTAT, -1 until read (put_hdr in nvn_internal.h reads it)
static pthread_mutex_t g_cs_mu = PTHREAD_MUTEX_INITIALIZER;
uint64_t dm_nvn_frame_count(void);
static int cs_on(void) { if (g_cs_on < 0) g_cs_on = pn_env_get("DM_NVN_CMDSTAT") != NULL; return g_cs_on; }
void cs_op(uint32_t op, uint32_t size) { if (!cs_on() || op >= 64) return; pthread_mutex_lock(&g_cs_mu); g_cs.op_n[op]++; g_cs.op_b[op] += size; pthread_mutex_unlock(&g_cs_mu); }
void cs_dump(void) {   // Called once per frame (at present)
    if (!cs_on()) return; uint64_t f = dm_nvn_frame_count(); if (f - g_cs.frame0 < 300) return;
    pthread_mutex_lock(&g_cs_mu); double n = (double)(f - g_cs.frame0); char top[700]; int k = 0; uint8_t used[64] = {0};
    for (int r = 0; r < 8; r++) { int bi = -1; for (int i = 0; i < 64; i++) if (!used[i] && g_cs.op_b[i] && (bi < 0 || g_cs.op_b[i] > g_cs.op_b[bi])) bi = i; if (bi < 0) break; used[bi] = 1;
        k += snprintf(top + k, sizeof top - k, " op %d: %.0f × %.0f bytes = %.1f KB;", bi, g_cs.op_n[bi] / n, (double)g_cs.op_b[bi] / (double)g_cs.op_n[bi], g_cs.op_b[bi] / n / 1024.0); }
    LOG("[nvn] command memory up to frame %llu: recorded per frame %.1f KB / %.0f records; segments from the game per frame %.2f, mean %.1f KB each (min %.1f / max %.1f); out-of-memory callbacks per frame %.2f; host-lent segments per frame %.3f; segment tails dropped on a switch per frame %.1f KB | per frame%s",
        (unsigned long long)f, g_cs.bytes / n / 1024.0, g_cs.recs / n, g_cs.grants / n, g_cs.grants ? g_cs.grant_bytes / (double)g_cs.grants / 1024.0 : 0, g_cs.grant_min / 1024.0, g_cs.grant_max / 1024.0, g_cs.cbs / n, g_cs.hostseg / n, g_cs.waste / n / 1024.0, top);
    memset(&g_cs, 0, sizeof g_cs); g_cs.frame0 = f; pthread_mutex_unlock(&g_cs_mu);
}
// New segment: if the recording in progress has records, write a JUMP at the end of the old segment to link it. A recording with none yet starts in the new segment
// (its first record is its handle), and the bytes at the old write position are not its own: after an END that took the last bytes there is no room there at all
static void cmd_new_segment(cmd_t *o, uint8_t *mem, size_t n) {
    uint8_t *start = align8(mem), *end = mem + n;
    if (o->recording == 1 && o->cur) { if (cs_on() && o->end > o->cur) { pthread_mutex_lock(&g_cs_mu); g_cs.waste += (uint64_t)(o->end - o->cur); pthread_mutex_unlock(&g_cs_mu); } put_hdr(o->cur, OP_JUMP, 16); memcpy(o->cur + 8, &start, 8);
        o->used += 16; }   // the JUMP also occupies guest memory of this recording: count it in used, so the game packing the next recording right behind by used does not overwrite it
    o->cur = start; o->end = end;
    __atomic_store_n(&o->mem_size, (uint64_t)((o->begin ? o->used : 0) + (size_t)(end - start)), __ATOMIC_RELAXED);   // GetCommandMemorySize until the next switch (AddCommandMemory sets it again after clearing used)
}
// Host-supplied segment when the game's own command memory runs out: when the game's out-of-memory callback cannot allocate from its command memory pool, it calls AddCommandMemory with an empty pool (p = NULL, n = 0)
// (opening the advanced stats page on the level 88 sorceress save: many list items in one frame, and the original implementation segfaulted here reading NULL+8). Our records are larger than real-device NVN commands, so the budget the game reserved for real-device usage is not necessarily enough,
// so this is not an error state of the game but something we must catch: provide a segment of host memory to keep recording. The segment is replayed in place at submit and reclaimed after being kept for 8 frames (submit is in the same frame as recording or the next one).
// (Do not use the whole game chunk as the range: SMBW sub-allocates many recordings out of one big chunk, and a later grant inside that chunk freed segments still in use.)
// Reclaim follows the game's command memory chunks, not a frame count: the game caches recorded command handles and CALLs them every frame until it re-records them itself (SMBW's object setup handles);
// once a handle was recorded into a host segment, the old "reclaim 8 frames after lending" rewrote the segment while the game still CALLed it (with overflow forced on the Mac, the replay read garbage commands: RGBA16F used as a depth format for a pipeline).
// A segment hangs off one recording through the JUMP at the end of its guest part: that recording occupies [BEGIN, end of JUMP) in guest memory, and the game only gives those bytes out again once they are dead
// (when it re-records that material in place; packing the next recording right behind by used never touches them, since used includes the JUMP). So a segment remembers that guest range and is reclaimed when the game gives out memory
// overlapping it; segments overflowing from a host segment keep the same range.
// The segment pool grows on demand (SMBW opening course: many small command buffers each overflow once per frame, and the old fixed 64 segments × 1 MB ran out within 8 frames); abort only beyond HOSTSEG_CAP in total.
// #807. A segment is HOSTSEG_SZ, except that a record larger than HOSTSEG_SZ gets a segment that holds it (hostseg_size). An empty pool with a length of at most
// HOSTSEG_SMALL outside a recording takes no segment: it gets a room of HOSTSEG_SMALL in a shared chunk (cmdarena_grant, crates/rt-memory/src/nvn_cmd_rooms.rs), and the room's unused tail goes back
// when the recording ends in it (Super Mario Odyssey hands out such a 512-byte grant before each display list once its heap is full; a 256 KB segment each reached the cap
// entering the Wooded Kingdom, and a 4 KB segment each, all kept in g_hostseg, cost 504 MB in six minutes and a scan of 130,000 entries at every lend and every AddCommandMemory:
// 60 fps down to 20 on the AYN Thor, GitHub issue #807). A free segment is taken again only for a request of its own size; the cap counts every segment's and chunk's bytes.
// An empty-pool grant outside a recording means the game's own allocator for command memory came back empty. On hardware a null pool cannot be written to, so a game only gets here
// when the host's records outgrew what it measured for them (Odyssey's "DisplayList" heap: peanuts-docs/reference/memory.md, "Model heaps sized by the host's command record sizes").
// Those rooms have no guest range to be reclaimed by, so they are not reclaimed; the cap's abort names the state, and the fix belongs in the record sizes

#define HOSTSEG_SZ (256u << 10)
#define HOSTSEG_SMALL (4u << 10)
#define HOSTSEG_CAP (1u << 30)
uint64_t dm_nvn_frame_count(void);
typedef struct { uint8_t *mem; size_t n; uint64_t frame; int busy; uintptr_t org_lo, org_hi; } hostseg_t;   // org: the guest range of the recording it hangs off (0 = unknown, never reclaimed; except UE 4.20's age reuse in hostseg_take)
static hostseg_t *g_hostseg; static int g_nhostseg, g_caphostseg; static uint64_t g_hostseg_bytes;
static pthread_mutex_t g_hostseg_mu = PTHREAD_MUTEX_INITIALIZER;
static size_t hostseg_size(const cmd_t *o, int empty_pool, size_t want) {
    (void)o; if (empty_pool) return HOSTSEG_SZ;   // #807, the small grants outside a recording take a room (cmdarena_grant)
    return want + 16 > HOSTSEG_SZ ? (want + 16 + 0xfff) & ~(size_t)0xfff : HOSTSEG_SZ;   // 16: room for the next JUMP (want holds OP_RESERVE already, this is slack for the alignment)
}
// Take a segment of n bytes: origin = the current recording's guest bytes in the last grant through the JUMP; if the write pointer is already in a host segment (overflowing again), keep that segment's origin
static uint8_t *hostseg_take(const cmd_t *o, size_t n) {
    static unsigned total; uint64_t f = dm_nvn_frame_count(); uint8_t *m = NULL;
    uintptr_t lo = 0, hi = 0, cur = o ? (uintptr_t)o->cur : 0;
    pthread_mutex_lock(&g_hostseg_mu);
    int in_seg = 0;   // by the segment's end too: a small segment can end where another one starts
    for (int i = 0; i < g_nhostseg && cur; i++) if (cur >= (uintptr_t)g_hostseg[i].mem && o->end == g_hostseg[i].mem + g_hostseg[i].n) { lo = g_hostseg[i].org_lo; hi = g_hostseg[i].org_hi; in_seg = 1; break; }
    if (!in_seg && o && o->recording && o->cur) {
        lo = o->recording == 1 && o->begin && (uintptr_t)o->begin <= cur ? (uintptr_t)o->begin : cur;
        // AddCommandMemory can switch to a disjoint guest block mid-list. begin still names the first block, but used
        // was reset at the last guest grant. A grant in the gap must not release the segment holding this list's tail.
        if (cur - lo > o->used) lo = cur - o->used;
        hi = cur + 16;
    }
    for (int i = 0; i < g_nhostseg && !m; i++)
        if (!g_hostseg[i].busy && g_hostseg[i].n == n) { g_hostseg[i] = (hostseg_t){ g_hostseg[i].mem, n, f, 1, lo, hi }; m = g_hostseg[i].mem; }
    // a segment lent to an empty-pool grant (origin 0, no guest range) whose command buffer the game finalized long ago is reusable. BORDERLANDS 3 creates one
    // command buffer a frame and each starts with no command memory: one 256 KB segment each, never handed back by a guest range, reaching the 1 GB cap at ~4,000 frames.
    // Reusing the oldest such segment once it is 8 frames old is safe: the replay runs at most 1 frame behind (the segment's commands are consumed). A segment with a guest
    // origin stays governed by hostseg_release (SMBW's CALLed handles keep their range alive).
    if (!m && dm_ue_malloc_ue4_20()) for (int i = 0; i < g_nhostseg && !m; i++)   // UE 4.20 only; other games keep the rule above (origin 0 is never reclaimed)
        if (g_hostseg[i].busy && g_hostseg[i].n == n && !g_hostseg[i].org_lo && !g_hostseg[i].org_hi && g_hostseg[i].frame + 8 < f) {
            g_hostseg[i] = (hostseg_t){ g_hostseg[i].mem, n, f, 1, lo, hi }; m = g_hostseg[i].mem;
        }
    if (!m && g_hostseg_bytes + n <= HOSTSEG_CAP && (m = malloc(n))) {
        if (g_nhostseg == g_caphostseg) { g_caphostseg = g_caphostseg ? g_caphostseg * 2 : 64; g_hostseg = realloc(g_hostseg, sizeof *g_hostseg * (size_t)g_caphostseg); }
        g_hostseg[g_nhostseg++] = (hostseg_t){ m, n, f, 1, lo, hi }; g_hostseg_bytes += n;
    }
    unsigned t = ++total; int ns = g_nhostseg; uint64_t bytes = g_hostseg_bytes;
    pthread_mutex_unlock(&g_hostseg_mu);
    if (!m) die("NVN command memory: the game's pool is empty and host-lent segments reached %u MB without being reclaimed by the game's blocks", HOSTSEG_CAP >> 20);
    if (t == 1 || t % 1024 == 0) LOG("[nvn] the game's command memory ran short, the host lends a segment of %zu KB (%u times so far, frame %llu, segment pool %d segments, %llu KB)", n >> 10, t, (unsigned long long)f, ns, (unsigned long long)(bytes >> 10));
    return m;
}
// #807, rooms for empty-pool grants (see above HOSTSEG_SZ; crates/rt-memory/src/nvn_cmd_rooms.rs). The chunks are not in g_hostseg and count toward HOSTSEG_CAP.
// One arena per thread, of PN_MEM_CMD_LANES lanes: a room goes back only while it is the last one handed out in its lane. With one arena for all and no lanes, a third of
// Odyssey's rooms in the Wooded Kingdom were kept whole (240 MB in six minutes): its thread grants for a second display list before the first one ends. A room is
// reserved whole at its grant, so a recording ended on another thread than its grant's only keeps its whole room. The counts in the log line: grants whose command buffer was initialized again since its last recording (no write
// pointer: Odyssey's case, every grant), and rooms whose tail went back
static __thread PnCmdRooms t_cmdarena; static atomic_int g_cmdarena_on; static unsigned g_cmdarena_chunks, g_cmdarena_grants, g_cmdarena_fresh; static atomic_uint g_cmdarena_back;
static uint8_t *cmdarena_room(void) {   // NULL at the cap
    uint8_t *p = pn_mem_cmd_room(&t_cmdarena, HOSTSEG_SMALL), *m = NULL;
    if (p) return p;
    pthread_mutex_lock(&g_hostseg_mu);
    if (g_hostseg_bytes + HOSTSEG_SZ <= HOSTSEG_CAP && (m = malloc(HOSTSEG_SZ))) { g_hostseg_bytes += HOSTSEG_SZ; g_cmdarena_chunks++; }
    unsigned k = g_cmdarena_chunks; uint64_t bytes = g_hostseg_bytes;
    pthread_mutex_unlock(&g_hostseg_mu);
    if (!m) return NULL;
    atomic_store_explicit(&g_cmdarena_on, 1, memory_order_relaxed);
    if (k == 1 || k % 64 == 0) LOG("[nvn] the game's command memory ran short, the host lends rooms of %u KB from chunks of %u KB (%u grants so far, %u from a command buffer initialized again, %u rooms' tails given back; frame %llu, %u chunks, %llu KB lent in all)",
        HOSTSEG_SMALL >> 10, HOSTSEG_SZ >> 10, g_cmdarena_grants, g_cmdarena_fresh, atomic_load(&g_cmdarena_back), (unsigned long long)dm_nvn_frame_count(), k, (unsigned long long)(bytes >> 10));
    return pn_mem_cmd_room_in(&t_cmdarena, m, HOSTSEG_SZ, HOSTSEG_SMALL);
}
static void cmdarena_grant(cmd_t *o) {
    pthread_mutex_lock(&g_hostseg_mu); g_cmdarena_grants++; if (!o->cur) g_cmdarena_fresh++; pthread_mutex_unlock(&g_hostseg_mu);   // counts for the log line
    uint8_t *p = cmdarena_room();
    if (!p) die("NVN command memory: the game's pool is empty and host-lent segments reached %u MB without being reclaimed by the game's blocks", HOSTSEG_CAP >> 20);
    cmd_new_segment(o, p, HOSTSEG_SMALL);
}
// EndRecording: a recording that ended in the room handed out last gives the room's tail back, and its command buffer's segment ends at the END
static void cmdarena_end(cmd_t *o) {
    if (!atomic_load_explicit(&g_cmdarena_on, memory_order_relaxed)) return;
    if (pn_mem_cmd_room_end(&t_cmdarena, o->cur, o->end)) { o->end = o->cur; atomic_fetch_add_explicit(&g_cmdarena_back, 1, memory_order_relaxed);
        __atomic_store_n(&o->mem_size, (uint64_t)(o->begin ? o->used : 0), __ATOMIC_RELAXED); }   // the segment now ends here: GetCommandMemorySize stays used + free (free is 0)
}
// A recording's first record on a command buffer whose room was given back, with no grant since (the game recording another list without granting again, as the 4 KB
// segment allowed): a new room right where the tail went back, if nothing took it meanwhile. 1: done
static int cmdarena_reopen(cmd_t *o) {
    if (!atomic_load_explicit(&g_cmdarena_on, memory_order_relaxed) || o->recording != 2 || !o->cur || o->cur != o->end) return 0;
    uint8_t *p = pn_mem_cmd_room_reopen(&t_cmdarena, o->end, HOSTSEG_SMALL);
    if (p) cmd_new_segment(o, p, HOSTSEG_SMALL);
    return p != NULL;
}

// The game gives out [lo, hi): segments whose recording's guest bytes overlap it are dead, reclaim them
static void hostseg_release(uintptr_t lo, uintptr_t hi) {
    pthread_mutex_lock(&g_hostseg_mu);
    for (int i = 0; i < g_nhostseg; i++) if (g_hostseg[i].busy && g_hostseg[i].org_hi > lo && g_hostseg[i].org_lo < hi) g_hostseg[i].busy = 0;
    pthread_mutex_unlock(&g_hostseg_mu);
}
NVN(nvnCommandBufferAddCommandMemory, void, NVNcommandBuffer *c, const NVNmemoryPool *p, ptrdiff_t off, size_t n) {
    const pool_t *pl = (const pool_t *)p;
    if (!pl && n && n <= HOSTSEG_SMALL && !CB(c)->recording) { if (cs_on()) { pthread_mutex_lock(&g_cs_mu); g_cs.hostseg++; pthread_mutex_unlock(&g_cs_mu); } cmdarena_grant(CB(c)); return; }   // #807
    if (!pl || n < 64) { if (cs_on()) { pthread_mutex_lock(&g_cs_mu); g_cs.hostseg++; pthread_mutex_unlock(&g_cs_mu); } size_t sz = hostseg_size(CB(c), !pl, n); cmd_new_segment(CB(c), hostseg_take(CB(c), sz), sz); return; }
    if (!pl->mem) { LOG("[RED] AddCommandMemory: pool has no CPU storage"); return; }
    hostseg_release((uintptr_t)(pl->mem + off), (uintptr_t)(pl->mem + off + n));
    dm_guest_write_prepare(pl->mem + off, n);
    if (cs_on()) { pthread_mutex_lock(&g_cs_mu); g_cs.grants++; g_cs.grant_bytes += n; if (!g_cs.grant_min || n < g_cs.grant_min) g_cs.grant_min = n; if (n > g_cs.grant_max) g_cs.grant_max = n; pthread_mutex_unlock(&g_cs_mu); }
    { static int cblog = -1; if (cblog < 0) cblog = pn_env_get("DM_NVN_CBLOG") != NULL; static uint64_t ng; if (cblog && (++ng <= 60 || ng % 500 == 0)) LOG("[nvn] AddCommandMemory #%llu cmd=%p pool %p +%#lx length %#zx (recording %d)", (unsigned long long)ng, (void *)c, (const void *)pl, (long)off, n, CB(c)->recording); }
    cmd_new_segment(CB(c), pl->mem + off, n);
    CB(c)->used = 0;   // GetCommandMemoryUsed counts from the start of the memory the game last added, across recordings (see there)
    __atomic_store_n(&CB(c)->mem_size, (uint64_t)(CB(c)->end - CB(c)->cur), __ATOMIC_RELAXED);   // GetCommandMemorySize, a stored value (see there)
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
    o->cb((NVNcommandBuffer *)o, NVN_COMMAND_BUFFER_MEMORY_EVENT_OUT_OF_COMMAND_MEMORY, need, o->cb_data);
    int null_call = t_cmd_cb_null; t_cmd_cb = outer; t_cmd_cb_null = 0;
    static atomic_int logged;
    if (null_call && !atomic_exchange(&logged, 1)) { module_t *m = module_of((void *)o->cb);
        LOG("[nvn] command memory: the game's memory callback %s+%#llx called a null function (no out-of-memory handler set) for %u bytes: taken as adding none, the host lends a segment (logged once)",
            m ? m->name : "?", m ? (unsigned long long)((uint8_t *)(uintptr_t)o->cb - m->base) : (unsigned long long)(uintptr_t)o->cb, need); }
    return null_call;
}
// Get space for one record and keep `keep` bytes after it (OP_RESERVE, 0 for the END); if not enough, call back into the game per the NVN convention to add command memory
uint8_t *cmd_alloc_keep(cmd_t *o, uint32_t size, uint32_t keep) {
    size = (size + 7) & ~7u;
    for (int tries = 0, declined = 0; !o->cur || o->cur + size + keep > o->end; tries++) {
        // The game's callback cannot supply enough (newer-SDK games hand out small chunks sized for real-device commands, or disable the callback and manage memory themselves): continue recording in a host segment instead of aborting
        int lend = !o->cb || o->cb_disabled || tries == 2 || declined;
        if (lend && size + keep <= HOSTSEG_SMALL && cmdarena_reopen(o)) break;   // #807
        if (lend) {
            static int once; if (!once++) LOG("[nvn] command memory: the game's callback did not add enough (cb=%p, need %u bytes), using a host-lent segment", (void *)o->cb, size + keep);
            size_t sz = hostseg_size(o, 0, size + keep); cmd_new_segment(o, hostseg_take(o, sz), sz); break;
        }
        if (cs_on()) { pthread_mutex_lock(&g_cs_mu); g_cs.cbs++; pthread_mutex_unlock(&g_cs_mu); }
        { static int cblog = -1; if (cblog < 0) cblog = pn_env_get("DM_NVN_CBLOG") != NULL; static uint64_t ncb;
          if (cblog && (++ncb <= 40 || ncb % 1000 == 0)) LOG("[nvn] command memory callback #%llu cmd=%p need %u (used in this segment %ld)", (unsigned long long)ncb, (void *)o, size + keep, o->cur && o->end ? (long)(o->cur - (o->end - 1)) : -1L); }
        declined = cmd_cb_call(o, size + keep);
    }
    if (cs_on()) { pthread_mutex_lock(&g_cs_mu); g_cs.bytes += size; g_cs.recs++; pthread_mutex_unlock(&g_cs_mu); }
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
    cmdarena_end(o);   // #807, a room's tail after the END goes back
    return (NVNcommandHandle)o->begin;
}
NVN(nvnCommandBufferIsRecording, NVNboolean, const NVNcommandBuffer *c) { return ((const cmd_t *)c)->recording != 0; }
// CopyCommands copies, as in NVN. The game may record over the source's command memory as soon as the copy is made; a CALL into it, read a frame
// later by the Android replay worker, found other records there (Unicorn Overlord: a record size of pixel data, then a jump into unmapped memory). Inline replay
// read the CALL at submit time, before the game reused the memory. The source's records are copied into this buffer up to its END, across its JUMPs.
// The largest record the host records: an uniform update of the NVN limit (64 KiB) and its header. A larger size is stale memory, never a record
enum { CMD_COPY_REC_MAX = (64 << 10) + 64 };
static void cmd_copy_list(cmd_t *o, const uint8_t *s) {
    for (unsigned n = 0; s && n < (1u << 22); n++) {
        if (dm_guest_unmapped((uintptr_t)s, 16)) {   // a jump (or a stale handle) into a page the guest has not mapped: reading it would fault
            static int once; if (!once++) LOG("[RED] CopyCommands: record %u of the source list at %p is in memory the guest has not mapped: the copy stops there", n, (const void *)s);
            return;
        }
        op_hdr h; memcpy(&h, s, sizeof h);
        if (h.op == OP_END) return;
        if (h.op == OP_JUMP && h.size >= 16) { memcpy(&s, s + 8, 8); continue; }
        if (h.size < 8 || (h.size & 7) || h.op >= OP_COUNT_ || h.size > CMD_COPY_REC_MAX || dm_guest_unmapped((uintptr_t)s, h.size)) {
            static int once; if (!once++) LOG("[RED] CopyCommands: record %u of the source list at %p is not a record (op %u, size %u): the copy stops there", n, (const void *)s, h.op, h.size);
            return;
        }
        memcpy(cmd_alloc(o, h.size), s, h.size);
        s += h.size;
    }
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
// The size is the value stored at the last segment switch (cmd_new_segment, AddCommandMemory; cmdarena_end when a lent room's tail goes back), not used + free computed at the call: recording a command moves cur and used in two
// stores, so a thread reading both while another thread records saw the size drop by that command's size and come back. Super Smash Bros. Ultimate sorts objects by their command
// buffer's size (main+0x3851e80, a std::sort whose comparator calls GetCommandMemorySize) while its worker threads record into those buffers; the unguarded partition walked off the
// array's front on a size that changed mid-sort and read 0x40 + 0x10 (SIGSEGV at main+0x385201c, 19 s in, at the menus). On NVN the size changes only when memory is added
NVN(nvnCommandBufferGetCommandMemoryFree, size_t, const NVNcommandBuffer *c) { const cmd_t *m = (const cmd_t *)c; return m->cur && m->end > m->cur ? (size_t)(m->end - m->cur) : 0; }
NVN(nvnCommandBufferGetCommandMemorySize, size_t, const NVNcommandBuffer *c) { return (size_t)__atomic_load_n(&((const cmd_t *)c)->mem_size, __ATOMIC_RELAXED); }
NVN_NOPROTO(nvnCommandBufferSetCommandMemoryCallbackEnabled, void, NVNcommandBuffer *c, uint32_t on) { CB(c)->cb_disabled = !B(on); }

// ---------- Commands used by newer-SDK games (SMBW): most map onto existing record formats, the replay layer is unchanged ----------
// Singular / combined forms → plural / separate forms; state the replay layer does not have yet (conditional render, depth bounds, ...) is logged once and drawing continues (better to over-draw than to drop).

NVN(nvnCommandBufferCallCommands, void, NVNcommandBuffer *c, int n, const NVNcommandHandle *h) { cmd_call_lists(c, n, h); }   // a CALL; CopyCommands copies (cmd_copy_list)
