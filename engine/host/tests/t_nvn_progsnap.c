// A queue's program bindings (engine/gfx/nvn/nvn_progsnap.h): they outlast the record that made them, which names a copy of the program the host keeps
// (crates/rt-nvn/src/programs.rs, whose tests hold the copies and the keys), and a finalize drops the right ones. Then a command buffer sized as Unreal Engine 4.18
// (Dragon Quest XI S) does: 512 bytes for a whole PSO, which the 168-byte copy overflowed when it lay in the record
#include <stdio.h>
#include <stdlib.h>
#include "../../gfx/nvn/nvn_progsnap.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

_Static_assert(sizeof(op_hdr) + sizeof(p_bind_program) <= 24, "OP_BIND_PROGRAM record exceeds 24 bytes");
_Static_assert(sizeof(cmd_t) <= sizeof(NVNcommandBuffer), "cmd_t exceeds NVNcommandBuffer");

// what a BindProgram record of p names
static const prog_t *copied(prog_snap_t *s, const prog_t *p, uint64_t k0, uint64_t k1) {
    memset(s, 0, sizeof *s); s->p = *p; s->p.magic = PROG_SNAP_MAGIC;
    memcpy(s->key[0], &k0, 8); memcpy(s->key[1], &k1, 8); s->ok = 3; return &s->p;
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
static uint64_t key_of(const prog_t *p, unsigned st) { uint64_t v; memcpy(&v, ((const prog_snap_t *)p)->key[st], 8); return p->magic == PROG_SNAP_MAGIC ? v : 0; }

// Minimal command buffer model matching hle_nvn.c cmd_alloc_keep / rec / SetCommandMemoryCallbackEnabled
static uint8_t g_host_fallback[2048];
static void test_oom_cb(NVNcommandBuffer *c, NVNcommandBufferMemoryEvent ev, size_t minsz, void *data) {
    (void)c; (void)ev; (void)minsz;
    if (data) *(int *)data += 1;
}
static void sim_cmd_init(cmd_t *o, uint8_t *mem, size_t n, PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC cb, void *cb_data) {
    memset(o, 0, sizeof *o);
    o->magic = MAGIC('C', 'M', 'D', 'B');
    o->cb = (void *)cb; o->cb_data = cb_data;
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
        ((PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC)o->cb)((NVNcommandBuffer *)o, NVN_COMMAND_BUFFER_MEMORY_EVENT_OUT_OF_COMMAND_MEMORY, size + keep, o->cb_data);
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
    static const uint8_t ctl0[0x880], ctl1[0x880];
    uint64_t k0 = 0x1111222233334444ull, k1 = 0x5555666677778888ull;
    const prog_t game = {.magic = PROG_MAGIC, .nstage = 2, .serial = 7, .sd = {{0x4045554e00, ctl0}, {0x4045554f00, ctl1}}};
    prog_snap_t of_game, of_other, of_stage;
    const prog_t *p = copied(&of_game, &game, k0, k1);

    // memory the game finalized or reused is no program (Assassin's Creed Brotherhood finalized programs during play)
    const prog_t late = {.magic = PROG_MAGIC, .nstage = 1, .serial = 8}, dead = {.nstage = 6, .serial = 0x4000000003ull};
    CHECK(nvn_prog_is_program(&late) && nvn_prog_is_program(p), "a program object or a record's copy was not taken as a program");
    CHECK(!nvn_prog_is_program(&dead) && !nvn_prog_is_program(NULL), "a finalized program object was taken as a program");

    // the queue bindings a finalize drops (vka_exec.c prog_unbind): the owner retires its serial and its records' copies go; a copy of the object retires none, and
    // the owner's bindings stay (Ori and the Will of the Wisps draws with copies, crates/rt-nvn programs.rs); a binding of the object itself (a capture's replay) goes as before
    CHECK(nvn_prog_bound_gone(p, &game, 7), "the owner's finalize left a record's copy of its serial bound");
    CHECK(!nvn_prog_bound_gone(p, &game, 0), "a copy's finalize dropped the owner's binding");
    CHECK(!nvn_prog_bound_gone(p, &game, 8), "a finalize dropped another serial's binding");
    CHECK(nvn_prog_bound_gone(&late, &late, 0), "a binding of the finalized object itself stayed");
    CHECK(!nvn_prog_bound_gone(NULL, &game, 7), "an empty binding was dropped");

    // the queue's bindings last into later submissions, while the record in guest command memory may be overwritten once the fence passes
    qstate_t q; memset(&q, 0, sizeof q);
    prog_t other = {.magic = PROG_MAGIC, .nstage = 1, .serial = 11}; other.sd[0] = (PnNvnShaderData){0x4045555000, ctl0};
    q_bind(&q, p, 0x1f);
    CHECK(q.bst[0] == q.bst[1] && q.bst[0] != p, "the stages of one bind do not share the queue's own copy");
    memset(&of_game, 0xcc, sizeof of_game);   // a copy in the record: the game writes new commands over it
    CHECK(nvn_prog_is_program(q.bst[0]) && q.bst[0]->serial == 7 && q.bst[0]->nstage == 2 && q.bst[1]->sd[1].control == ctl1,
          "the binding read the reused command memory (serial %llu)", (unsigned long long)q.bst[0]->serial);
    CHECK(key_of(q.bst[1], 1) == k1, "the queue's copy lost the keys SetShaders made");
    q_bind(&q, copied(&of_other, &other, 0, 0), 0x1);   // a later bind of stage 0 only: stage 1 keeps the first program
    CHECK(q.bst[0]->serial == 11 && q.bst[1]->serial == 7, "rebinding stage 0 changed stage 1's program (%llu, %llu)", (unsigned long long)q.bst[0]->serial, (unsigned long long)q.bst[1]->serial);
    for (unsigned st = 0; st < 8; st++) if (st != 5) { prog_t ps = {.magic = PROG_MAGIC, .nstage = 1, .serial = 100 + st}; q_bind(&q, copied(&of_stage, &ps, 0, 0), 1u << st); }
    prog_t pc = {.magic = PROG_MAGIC, .nstage = 1, .serial = 200}; q_bind(&q, copied(&of_stage, &pc, 0, 0), 0x20);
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
    pb->prog = p; pb->stages = 0x1f;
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

    if (fails) { printf("t_nvn_progsnap: %d failure(s)\n", fails); return 1; }
    printf("t_nvn_progsnap: ok\n");
    return 0;
}
