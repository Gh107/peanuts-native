// A BindProgram record holds only p_bind_program (24 bytes) pointing to an immutable host-allocated prog_snap_t (engine/gfx/nvn/nvn_progsnap.h; hle_nvn.c
// nvnCommandBufferBindProgram). Assassin's Creed Brotherhood finalized programs during play and its heap reused their memory before the replay thread reached
// the records that bound them; UE4.18 (Dragon Quest XI S) overflowed tiny 512-byte PSO command buffers when the 168-byte snapshot lived inline in command memory.
#include <stdio.h>
#include <stdlib.h>
#include "../../gfx/nvn/nvn_progsnap.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

_Static_assert(sizeof(op_hdr) + sizeof(p_bind_program) <= 24, "OP_BIND_PROGRAM record exceeds 24 bytes");
_Static_assert(sizeof(cmd_t) <= sizeof(NVNcommandBuffer), "cmd_t exceeds NVNcommandBuffer");

static nvn_snap_arena_t g_arena;
static const prog_snap_t *bind_host(const prog_snap_t **cached, const prog_t *p, const uint8_t (*key)[8], uint8_t ok, p_bind_program *r) {
    const prog_snap_t *s = nvn_prog_snap_cached(&g_arena, cached, p, key, ok);
    r->prog = s ? &s->p : p;
    r->stages = 0x1f;
    return s;
}

// a queue's program bindings as vka_dstate holds them (vka.h: bst, cprog, pown) and the replay's bind (vka_draw.c own_prog, vka_state_op OP_BIND_PROGRAM)
typedef struct { const prog_t *bst[8], *cprog; prog_snap_t pown[10]; } qstate_t;
static void q_bind(qstate_t *q, const prog_t *p, unsigned stages) {
    const prog_t *refs[9]; for (unsigned st = 0; st < 8; st++) refs[st] = q->bst[st]; refs[8] = q->cprog;
    const prog_t *bp = nvn_prog_own(q->pown, 10, refs, 9, p);
    if (stages & 0x20) q->cprog = bp;
    for (unsigned st = 0; st < 8; st++) if (st != 5 && (stages >> st & 1)) q->bst[st] = bp;
}
static void q_moved(qstate_t *to, const qstate_t *from) {
    for (unsigned st = 0; st < 8; st++) to->bst[st] = nvn_prog_moved(to->bst[st], from->pown, to->pown, 10);
    to->cprog = nvn_prog_moved(to->cprog, from->pown, to->pown, 10);
}
static int in_pool(const qstate_t *q, const prog_t *p) { uintptr_t a = (uintptr_t)p; return a >= (uintptr_t)q->pown && a < (uintptr_t)(q->pown + 10); }
static uint64_t key_of(const prog_t *p, unsigned st) { uint8_t k[8]; uint64_t v = 0; if (!nvn_prog_snap_key(p, st, k)) return 0; memcpy(&v, k, 8); return v; }

// Minimal command buffer model matching hle_nvn.c cmd_alloc_keep / rec / SetCommandMemoryCallbackEnabled
static uint8_t g_host_fallback[2048];
static void test_oom_cb(NVNcommandBuffer *c, NVNcommandBufferMemoryEvent ev, size_t minsz, void *data) {
    (void)c; (void)ev; (void)minsz;
    if (data) *(int *)data += 1;
}
static void sim_cmd_init(cmd_t *o, uint8_t *mem, size_t n, PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC cb, void *cb_data) {
    memset(o, 0, sizeof *o);
    o->magic = MAGIC('C', 'M', 'D', 'B');
    o->cb = cb; o->cb_data = cb_data;
    o->cb_disabled = 0;
    uint8_t *start = (uint8_t *)(((uintptr_t)mem + 7) & ~(uintptr_t)7);
    o->cur = start; o->end = mem + n;
}
static void sim_set_cb_enabled(cmd_t *o, uint32_t on) { o->cb_disabled = !(on & 0xffu); }
static uint8_t *sim_alloc_keep(cmd_t *o, uint32_t size, uint32_t keep, int *lent_out) {
    size = (size + 7u) & ~7u;
    for (int tries = 0; !o->cur || o->cur + size + keep > o->end; tries++) {
        int lend = !o->cb || o->cb_disabled || tries == 2;
        if (lend) {
            if (lent_out) *lent_out += 1;
            o->cur = g_host_fallback;
            o->end = g_host_fallback + sizeof g_host_fallback;
            break;
        }
        o->cb((NVNcommandBuffer *)o, NVN_COMMAND_BUFFER_MEMORY_EVENT_OUT_OF_COMMAND_MEMORY, size + keep, o->cb_data);
    }
    uint8_t *p = o->cur; o->cur += size; o->used += size;
    if (o->recording == 2) { o->begin = p; o->recording = 1; }
    return p;
}
static void *sim_rec(cmd_t *o, uint32_t op, size_t payload) {
    uint32_t sz = (uint32_t)((8 + payload + 7) & ~(size_t)7);
    uint8_t *p = sim_alloc_keep(o, sz, 16, NULL);
    op_hdr h = {op, sz}; memcpy(p, &h, sizeof h);
    memset(p + 8, 0, sz - 8);
    return p + 8;
}

int main(void) {
    static const uint8_t ctl0[0x880], ctl1[0x880], ctl2[0x880];
    uint8_t key[6][8] = {{0}}; uint64_t k0 = 0x1111222233334444ull, k1 = 0x5555666677778888ull; memcpy(key[0], &k0, 8); memcpy(key[1], &k1, 8);

    // 1. AC Brotherhood safety: finalize + poison guest NVNprogram memory before replay
    prog_t *game = malloc(sizeof *game);
    *game = (prog_t){.magic = PROG_MAGIC, .nstage = 2, .serial = 7};
    game->sd[0] = (NVNshaderData){0x4045554e00, ctl0}; game->sd[1] = (NVNshaderData){0x4045554f00, ctl1};
    const prog_snap_t *cached = NULL;
    p_bind_program rec_b; memset(&rec_b, 0xcc, sizeof rec_b);
    const prog_snap_t *s_first = bind_host(&cached, game, (const uint8_t (*)[8])key, 3, &rec_b);
    CHECK(s_first != NULL && cached == s_first, "initial bind did not allocate and cache host snapshot");

    // Repeated BindProgram on unchanged prog_t must deduplicate in O(1) without allocating a new slot
    uint64_t allocs_before = g_arena.allocs, hits_before = g_arena.hits;
    for (int i = 0; i < 10; i++) {
        p_bind_program r_dup;
        const prog_snap_t *s_dup = bind_host(&cached, game, (const uint8_t (*)[8])key, 3, &r_dup);
        CHECK(s_dup == s_first && r_dup.prog == &s_first->p, "repeated BindProgram allocated a new snapshot instead of deduplicating");
    }
    CHECK(g_arena.allocs == allocs_before && g_arena.hits == hits_before + 10,
          "repeated BindProgram stats wrong (allocs %llu->%llu, hits %llu->%llu)",
          (unsigned long long)allocs_before, (unsigned long long)g_arena.allocs,
          (unsigned long long)hits_before, (unsigned long long)g_arena.hits);

    // Distinct snapshot when pk gains a new key bit (e.g. lazy prog_key)
    uint64_t k2 = 0x9999aaaabbbbccccull; uint8_t key3[6][8] = {{0}};
    memcpy(key3[0], &k0, 8); memcpy(key3[1], &k1, 8); memcpy(key3[2], &k2, 8);
    prog_t prog3 = {.magic = PROG_MAGIC, .nstage = 3, .serial = 7, .sd = {{0x4045554e00, ctl0}, {0x4045554f00, ctl1}, {0x4045555000, ctl2}}};
    const prog_snap_t *cached3 = NULL; p_bind_program r_k1, r_k3;
    const prog_snap_t *s_k1 = bind_host(&cached3, &prog3, (const uint8_t (*)[8])key3, 1, &r_k1);
    const prog_snap_t *s_k3 = bind_host(&cached3, &prog3, (const uint8_t (*)[8])key3, 7, &r_k3);
    CHECK(s_k1 != s_k3 && key_of(&s_k1->p, 1) == 0 && key_of(&s_k3->p, 2) == k2, "gaining new keys did not allocate a fresh immutable snapshot");

    // Value-copied NVNprogram (Ori pattern): identical copy reuses cached snapshot; modified sd allocates fresh snapshot leaving original untouched
    prog_t ori_copy = *game;
    p_bind_program r_ori_same, r_ori_diff;
    const prog_snap_t *s_ori_same = bind_host(&cached, &ori_copy, (const uint8_t (*)[8])key, 3, &r_ori_same);
    CHECK(s_ori_same == s_first, "identical value-copied program did not reuse cached snapshot");
    ori_copy.sd[1].control = ctl2;
    const prog_snap_t *s_ori_diff = bind_host(&cached, &ori_copy, (const uint8_t (*)[8])key, 3, &r_ori_diff);
    CHECK(s_ori_diff != s_first && s_ori_diff->p.sd[1].control == ctl2 && s_first->p.sd[1].control == ctl1,
          "value-copied program with modified sd did not allocate a fresh snapshot while keeping old immutable");

    // SetShaders updating a program: new serial and cleared cache gives a fresh snapshot, leaving older prerecorded snapshot untouched
    prog_t updated = *game; updated.serial = 70; updated.sd[0].control = ctl2;
    const prog_snap_t *cached_upd = NULL; p_bind_program r_upd;
    const prog_snap_t *s_upd = bind_host(&cached_upd, &updated, (const uint8_t (*)[8])key, 3, &r_upd);
    CHECK(s_upd != s_first && s_upd->p.serial == 70 && s_upd->p.sd[0].control == ctl2 && s_first->p.serial == 7 && s_first->p.sd[0].control == ctl0,
          "SetShaders update mutated or aliased older snapshot");

    // Finalize and poison guest NVNprogram memory (Brotherhood pattern)
    game->magic = 0; memset(game, 0, sizeof *game); game->nstage = 6; game->serial = 0x4000000003ull; game->sd[1].control = (const void *)(uintptr_t)0x4000000003ull;

    const prog_t *p = rec_b.prog;   // what the replay reads (vka_draw.c vka_state_op OP_BIND_PROGRAM, vka_shader.c vka_prog_shaders)
    CHECK(p != game, "the record binds the game's program object: the replay reads its reused memory");
    CHECK(nvn_prog_is_program(p), "the record's program is not a program (magic %08x)", p->magic);
    CHECK(p->serial == 7 && p->nstage == 2, "the record's program has serial %llu and %u stages, not 7 and 2", (unsigned long long)p->serial, p->nstage);
    CHECK(p->sd[0].control == ctl0 && p->sd[1].control == ctl1, "the record's stages are not the ones bound");
    CHECK(key_of(p, 0) == k0 && key_of(p, 1) == k1, "the record does not carry the keys SetShaders made (%llx, %llx)", (unsigned long long)key_of(p, 0), (unsigned long long)key_of(p, 1));
    CHECK(key_of(p, 2) == 0, "a stage the program does not have has a key");

    // Host arena pointer immutability across >1 chunk boundary (>1024 slots) and soft cap exhaustion
    nvn_snap_arena_t multi = {0};
    prog_t p_chunk = {.magic = PROG_MAGIC, .nstage = 1, .serial = 1000, .sd = {{0x4045554e00, ctl0}}};
    const prog_snap_t *first_slot = nvn_prog_snap_cached(&multi, NULL, &p_chunk, NULL, 0);
    for (unsigned i = 1; i <= NVN_SNAP_CHUNK_SLOTS + 10; i++) {
        p_chunk.serial = 1000 + i;
        const prog_snap_t *si = nvn_prog_snap_cached(&multi, NULL, &p_chunk, NULL, 0);
        CHECK(si != NULL && si->p.serial == 1000 + i, "multi-chunk arena allocation failed at %u", i);
    }
    CHECK(multi.head && multi.head->next && first_slot->p.serial == 1000 && first_slot->p.sd[0].control == ctl0,
          "first-chunk snapshot corrupted or moved after second chunk allocation");
    multi.cap = multi.bytes;   // simulate hitting the soft cap: next chunk allocation returns NULL cleanly
    p_chunk.serial = 99999;
    for (unsigned i = 0; i <= NVN_SNAP_CHUNK_SLOTS; i++) (void)nvn_prog_snap_cached(&multi, NULL, &p_chunk, NULL, 0);
    CHECK(nvn_prog_snap_cached(&multi, NULL, &p_chunk, NULL, 0) == NULL, "arena exceeded configured soft cap");
    nvn_snap_arena_free(&multi);

    // a program whose keys SetShaders could not make (its code not placed yet): the snapshot carries none, prog_key makes them at the first draw as before
    prog_t late = {.magic = PROG_MAGIC, .nstage = 1, .serial = 8}; const prog_snap_t *c_late = NULL; p_bind_program bl;
    bind_host(&c_late, &late, NULL, 0, &bl);
    CHECK(bl.prog != &late && key_of(bl.prog, 0) == 0, "a program without keys at its bind got a key from the record");

    // an object that is no program when it is bound (finalized before the bind): recorded as is, and the replay refuses to read it
    prog_t dead = {.magic = 0, .nstage = 6, .serial = 9}; p_bind_program bd;
    bind_host(NULL, &dead, (const uint8_t (*)[8])key, 3, &bd);
    CHECK(bd.prog == &dead && !nvn_prog_is_program(bd.prog), "a finalized program object was taken as a program");
    CHECK(!nvn_prog_is_program(game), "the reused memory was taken as a program");

    // the queue bindings a finalize drops (vka_exec.c prog_unbind): the owner retires its serial and its records' copies go; a copy of the object retires none, and
    // the owner's bindings stay (Ori and the Will of the Wisps draws with copies, crates/rt-nvn prog_keys.rs); a binding of the object itself (a capture's replay) goes as before
    CHECK(nvn_prog_bound_gone(p, game, 7), "the owner's finalize left a record's copy of its serial bound");
    CHECK(!nvn_prog_bound_gone(p, game, 0), "a copy's finalize dropped the owner's binding");
    CHECK(!nvn_prog_bound_gone(p, game, 8), "a finalize dropped another serial's binding");
    CHECK(nvn_prog_bound_gone(&late, &late, 0), "a binding of the finalized object itself stayed");
    CHECK(!nvn_prog_bound_gone(NULL, game, 7), "an empty binding was dropped");

    // the queue's bindings last into later submissions, while the record in guest command memory may be overwritten once the fence passes
    qstate_t q; memset(&q, 0, sizeof q);
    prog_t other = {.magic = PROG_MAGIC, .nstage = 1, .serial = 11}; other.sd[0] = (NVNshaderData){0x4045555000, ctl0};
    p_bind_program r1, r2; const prog_snap_t *c1 = NULL, *c2 = NULL;
    bind_host(&c1, &(prog_t){.magic = PROG_MAGIC, .nstage = 2, .serial = 7, .sd = {{0x4045554e00, ctl0}, {0x4045554f00, ctl1}}}, (const uint8_t (*)[8])key, 3, &r1);
    q_bind(&q, r1.prog, 0x1f);
    CHECK(q.bst[0] == q.bst[1] && q.bst[0] != r1.prog, "the stages of one bind do not share the queue's own copy");
    memset(&r1, 0xcc, sizeof r1);   // the game writes new commands over the record
    CHECK(nvn_prog_is_program(q.bst[0]) && q.bst[0]->serial == 7 && q.bst[0]->nstage == 2 && q.bst[1]->sd[1].control == ctl1,
          "the binding read the reused command memory (serial %llu)", (unsigned long long)q.bst[0]->serial);
    CHECK(key_of(q.bst[1], 1) == k1, "the queue's copy lost the keys SetShaders made");
    bind_host(&c2, &other, NULL, 0, &r2); q_bind(&q, r2.prog, 0x1);   // a later bind of stage 0 only: stage 1 keeps the first program
    CHECK(q.bst[0]->serial == 11 && q.bst[1]->serial == 7, "rebinding stage 0 changed stage 1's program (%llu, %llu)", (unsigned long long)q.bst[0]->serial, (unsigned long long)q.bst[1]->serial);
    for (unsigned st = 0; st < 8; st++) if (st != 5) { p_bind_program rs; const prog_snap_t *cs = NULL; prog_t ps = {.magic = PROG_MAGIC, .nstage = 1, .serial = 100 + st}; bind_host(&cs, &ps, NULL, 0, &rs); q_bind(&q, rs.prog, 1u << st); }
    p_bind_program rc; const prog_snap_t *cc = NULL; prog_t pc = {.magic = PROG_MAGIC, .nstage = 1, .serial = 200}; bind_host(&cc, &pc, NULL, 0, &rc); q_bind(&q, rc.prog, 0x20);
    int distinct = 1; for (unsigned st = 0; st < 8; st++) if (st != 5) distinct &= q.bst[st]->serial == 100 + st && in_pool(&q, q.bst[st]);
    CHECK(distinct && q.cprog->serial == 200 && in_pool(&q, q.cprog), "eight programs bound at once do not each have their own copy in the queue's pool");
    // a queue's state copied whole (vka_exec.c vka_rp_queue_activate): its bindings move to the copy's own pool, so the state it came from may change
    qstate_t q2 = q; q_moved(&q2, &q); memset(&q, 0, sizeof q);
    int moved = 1; for (unsigned st = 0; st < 8; st++) if (st != 5) moved &= q2.bst[st]->serial == 100 + st && in_pool(&q2, q2.bst[st]);
    CHECK(moved && q2.cprog->serial == 200, "a copied queue state still names the pool of the state it was copied from");
    CHECK(nvn_prog_bound_gone(q2.bst[3], &(prog_t){0}, 103), "a finalize of the serial left the queue's own copy bound");
    // the program object itself (not a record's copy) is bound as it is, so prog_unbind still drops it at its finalize
    q_bind(&q2, &other, 0x1); CHECK(q2.bst[0] == &other, "the program object itself was copied into the queue's pool");

    // 3. Compact OP_BIND_PROGRAM (24 B) + UE4.18 PSO 512-byte command buffer simulation
    uint8_t pso_mem[512] __attribute__((aligned(8)));
    cmd_t pso; int pso_oom = 0;
    sim_cmd_init(&pso, pso_mem, sizeof pso_mem, test_oom_cb, &pso_oom);
    pso.recording = 2;
    p_bind_program *pb = sim_rec(&pso, OP_BIND_PROGRAM, sizeof(p_bind_program));
    pb->prog = &s_first->p; pb->stages = 0x1f;
    static const size_t state_sz[6] = {sizeof(blend_st), sizeof(color_st), sizeof(chmask_st), sizeof(ms_st), sizeof(poly_st), sizeof(ds_st)};
    for (int k = 0; k < 6; k++) {
        p_bind_state *bs = sim_rec(&pso, OP_BIND_STATE, offsetof(p_bind_state, bytes) + state_sz[k]);
        bs->kind = k;
    }
    p_bind_vattr *va = sim_rec(&pso, OP_BIND_VATTR, offsetof(p_bind_vattr, st) + 4u * 8u);
    va->first = 0; va->n = 8;
    p_bind_vstream *vs = sim_rec(&pso, OP_BIND_VSTREAM, offsetof(p_bind_vstream, st) + 8u * 4u);
    vs->first = 0; vs->n = 4;
    uint8_t *pend = sim_alloc_keep(&pso, 8, 0, NULL);
    op_hdr endh = {OP_END, 8}; memcpy(pend, &endh, sizeof endh);
    pso.recording = 0;
    CHECK(pso_oom == 0, "UE4 PSO 512-byte buffer overflowed and invoked OOM callback (%d times, used %llu bytes)", pso_oom, (unsigned long long)pso.used);
    CHECK(pso.used <= 512, "UE4 PSO command buffer used %llu > 512 bytes", (unsigned long long)pso.used);

    // 4. nvnCommandBufferSetCommandMemoryCallbackEnabled(0/1) behavior
    uint8_t cb_mem[64] __attribute__((aligned(8)));
    cmd_t ccb; int oom_cnt = 0, lent = 0;
    sim_cmd_init(&ccb, cb_mem, sizeof cb_mem, test_oom_cb, &oom_cnt);
    CHECK(ccb.cb_disabled == 0, "Initialize did not clear cb_disabled");
    ccb.recording = 2;
    sim_set_cb_enabled(&ccb, 0);
    CHECK(ccb.cb_disabled == 1, "SetCommandMemoryCallbackEnabled(0) did not set cb_disabled");
    sim_alloc_keep(&ccb, 64, 16, &lent);
    CHECK(oom_cnt == 0 && lent == 1, "disabled callback was invoked (oom=%d lent=%d)", oom_cnt, lent);
    // Unextended Switch 8-bit boolean with dirty upper bits (0xdead0000 -> false)
    sim_set_cb_enabled(&ccb, 0xdead0000u);
    CHECK(ccb.cb_disabled == 1, "SetCommandMemoryCallbackEnabled(0xdead0000) did not mask low 8 bits");
    // Re-enable callback and verify OOM triggers callback before lending on tries == 2
    sim_cmd_init(&ccb, cb_mem, sizeof cb_mem, test_oom_cb, &oom_cnt);
    sim_set_cb_enabled(&ccb, 1);
    CHECK(ccb.cb_disabled == 0, "SetCommandMemoryCallbackEnabled(1) did not clear cb_disabled");
    sim_alloc_keep(&ccb, 64, 16, &lent);
    CHECK(oom_cnt == 2 && lent == 2, "re-enabled callback did not fire twice before lend (oom=%d lent=%d)", oom_cnt, lent);

    nvn_snap_arena_free(&g_arena);
    free(game);
    if (fails) { printf("t_nvn_progsnap: %d failure(s)\n", fails); return 1; }
    printf("t_nvn_progsnap: ok\n");
    return 0;
}
