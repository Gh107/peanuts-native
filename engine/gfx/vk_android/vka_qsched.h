// NVN queue dependencies on the one Vulkan queue: the replay worker (replay_worker.rs) replays the game's submissions in the order it made them, which is one valid order only
// while no queue waits for another. nvnCommandBufferWaitEvent / WaitSync and nvnQueueWaitSync make a queue's later work wait for a producer on another queue, which the game may
// submit later: Ocarina of Time submits its ambient-cache pass on queue 5 (it waits for an event) before the SH lighting pass on queue 1 that signals it, every frame. Replayed
// in submission order, the consumer read last frame's lighting (a pale outline around Link, scene-wide lighting flashes: upstream ea0c98df on the Mac).
//
// Here an unresolved wait parks only its own logical queue, and the other queues' submissions go on being replayed. A submission whose first wait comes before any event
// signal in it (PnQueueSub.w0kind) and does not hold when the worker reaches it is parked whole, before any of it is replayed: no cut, no extra commit (Ocarina of Time's
// waits). Otherwise the submission is cut at the wait (the part before it goes to the GPU); the rest and that queue's later submissions wait in its list. Once the producer has been replayed, the parked queue goes on, after it on the one
// in-order Vulkan queue, so the GPU runs them in the producer-consumer order.
// - Event waits use the SDK's predicates: EQUAL is exact equality, GEQUAL_WRAP is (uint32_t)(current - target) < 0x80000000. The value they see is the word as the replay
//   leaves it: a signal replayed but not completed yet counts with the value it writes (WRITE) or adds (ADD), so a wait on a queued signal goes on at once (upstream
//   04419bc2); otherwise the word in memory (a completed signal, nvnEventSignal on the CPU, or a plain store through mapped pool memory, polled every millisecond while parked).
// - A sync wait looks at what the sync held when its submission was submitted (qs_wsnap): never fenced, the wait passes at once (DRAGON BALL Sparking! ZERO waits on a sync
//   before its own queue fences it, upstream 9b69d27d); fenced, it goes on once that fence's submission has been handed to the queue whole.
// - Fences stay one timeline, reserved in submission order (gpb_last_fence, the syncs). A submission replayed while a lower fence is parked is handed to the queue without a
//   signal; the next submission after which every fence up to some value v has been handed signals v (qs_commit). Its completion effects (events, counter reports) are posted
//   with the signal that covers them, in the order they were recorded, so they never land before their GPU work.
// - Safety valves, each counted (the stats line): a present, a queue finalization, a CPU wait (SyncWait, Finish, a pool's release) for a fence a park holds once the
//   worker has nothing else to replay (the producer is not coming while that thread waits), a parked queue's
//   backlog past PN_QUEUE_BACKLOG_MAX, and QS_DEFER_MAX unsignalled submissions (their completion effects wait for a covering signal) release every parked queue in
//   fence order with their waits passed, as the replay ran before. A park longer than the park time (200 ms) is released too, with a [RED] line:
//   its producer did not come.
// - Waits for the CPU (gates): a wait whose event is set by the CPU (nvnEventSignal, or a store through mapped memory) has no producer in the replay. Parking it held the
//   replay of the waiting queue, and of every queue waiting on it, until the CPU's signal: Ocarina of Time begins each frame's main submission (queue 1) with a wait on an
//   event its CPU sets right after its SyncWait on the previous frame's main fence, so the next frame's 20 ms of recording began only once the GPU had finished the last one
//   (22 fps instead of 37 on the Honor, 2026-11-10). An event word whose parks were released twice in a row by memory, with no signal of the replay to that word while they were held (PN_QUEUE_GATE_LEARN),
//   is a CPU event: a later wait on it that does not hold is a gate (qs.gate): the replay goes on at once and the GPU waits (vka_dev.c "Gates": the next submission waits
//   for a semaphore value the host signals once the word holds). A gate that runs out of its time bans its word (back to parking).
// The parks, the gates and the order of the replay are rt-scheduler's (crates/rt-scheduler/src/queue_sched.rs), the fences and the event words too (queue_waits.rs). Here: the
// command records a submission holds, the reads of the game's memory, and the calls. No Vulkan: engine/host/tests/t_android_qsched.c runs the scheduler with a stand-in replay.
#pragma once
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "../../include/pn_scheduler.h"

enum { QS_NRET = 17, QS_DEFER_MAX = PN_QUEUE_DEFER_MAX };
enum { QS_WHY_PRESENT = PN_QUEUE_WHY_PRESENT, QS_WHY_FORGET = PN_QUEUE_WHY_FORGET, QS_WHY_CPU_WAIT = PN_QUEUE_WHY_CPU_WAIT, QS_WHY_SLOTS = PN_QUEUE_WHY_SLOTS,
       QS_WHY_BACKLOG = PN_QUEUE_WHY_BACKLOG, QS_WHY_TIMEOUT = PN_QUEUE_WHY_TIMEOUT, QS_WHY_PROG = PN_QUEUE_WHY_PROG, QS_NWHY = PN_QUEUE_WHYS };
static const char *const qs_why_name[QS_NWHY] = {"present", "queue finalized", "CPU wait", "command buffers", "backlog", "park time", "program finalized"};

// Where a submission cut at a wait goes on: the record after the wait, and the return points of the command lists that called it (innermost last)
typedef struct qs_cont { const uint8_t *p; int nret; const uint8_t *ret[QS_NRET]; } qs_cont;
typedef struct { const uint8_t *rec; uint64_t fence; } qs_wsnap;   // a WAIT_SYNC record and the fence its sync held when submitted (0: not fenced, the wait passes)

typedef struct qs_sub {
    PnQueueSub sub;   // first: the callbacks get its address
    int origin_ll;
    const uint8_t **h; int nh; struct PnNvnTwins *twins;  // the command handles (owned: freed with the submission), the copies they name (DM_NVN_RECORD_TWIN)
    qs_wsnap *ws; int nws, wsi;                           // its WAIT_SYNC snapshots in replay order (owned), the next one
    int hi, resumed; qs_cont cont;                        // replay goes on at handle hi (at cont when resumed)
    uint32_t rg_seq; int rg_on, tf_mode;                  // PEANUTS: DM_VK_RG_SHADOW: compared with the render graph's plan, its records replayed so far (rt-vk-backend diag/host/rg_facts.rs)
} qs_sub;
typedef PnQueueSched qs;

static inline volatile uint32_t *qs_word(size_t word) { return (volatile uint32_t *)word; }
static inline uint32_t qs_read_cb(void *c, size_t word) {
    return *qs_word(word);
}
static inline void qs_release_cb(void *c, PnQueueSub *p) {
    qs_sub *s = (qs_sub *)p;
    free((void *)s->h);
    free(s->ws);
    free(s);
}
// The two callbacks every user shares; run, done, now and park_ns are the caller's, timeout, note and gate optional
#define QS_CALLBACKS .read = qs_read_cb, .release = qs_release_cb

static inline uint64_t qs_commit(qs *sc, uint64_t f, int final) { return pn_sched_queue_commit(sc, f, final != 0); }   // final: the submission's last part, else the part before a wait
static inline uint64_t qs_park_min(qs *sc) { return pn_sched_queue_park_min(sc); }
static inline int qs_parked(const qs *sc) { return pn_sched_queue_parked(sc); }
static inline const PnQueueEvent *qs_ev_find(const qs *sc, const volatile uint32_t *w) { return pn_sched_queue_event_find(&sc->events, (size_t)w); }
static inline uint32_t qs_ev_value(qs *sc, const volatile uint32_t *w) { return pn_sched_queue_value(sc, (size_t)w); }
static inline void qs_gate_ban(qs *sc, const volatile uint32_t *w) { pn_sched_queue_gate_ban(sc, (size_t)w); }
static inline void qs_event_replayed(qs *sc, volatile uint32_t *w, uint32_t mode, uint32_t v) { pn_sched_queue_signal(sc, (size_t)w, mode, v); }   // OP_SIGNAL_EVENT, mode 0 WRITE / 1 ADD
// ---------- Waits (asked by the replay at a WAIT record of sc->cur) ----------
// A CPU thread that waits for a fence a park holds back does not pass the wait here: its producer may already be on its way (Ocarina of Time's queues 1 and 5 hand
// each other events within one frame while the game already waits for queue 1's fence), and passing it ran the consumer before its producer (issue #98: whole frames
// dark while walking, 2026-11-10). The worker releases the parks only when it cannot go on otherwise (replay_worker.rs step)
static inline int qs_wait_event(qs *sc, volatile uint32_t *w, uint32_t mode, uint32_t value) { return pn_sched_queue_wait_event(sc, (size_t)w, mode, value); }
static inline int qs_wait_sync(qs *sc, const uint8_t *rec) {
    qs_sub *s = (qs_sub *)sc->cur; if (!s) return 1;
    int i = s->wsi < s->nws && s->ws[s->wsi].rec == rec ? s->wsi : -1;
    for (int k = 0; i < 0 && k < s->nws; k++) if (s->ws[k].rec == rec) i = k;
    if (i < 0) return 1;   // not snapshotted (a replay outside a worker job): passes, as before
    if (!pn_sched_queue_wait_fence(sc, s->ws[i].fence)) return 0;
    s->wsi = i + 1; return 1;
}
static inline void qs_submit(qs *sc, qs_sub *s) { pn_sched_queue_submit(sc, &s->sub); }   // in the order the game made them; frees s when it is done
static inline int qs_poll(qs *sc) { return (int)pn_sched_queue_poll(sc); }
static inline void qs_force_all(qs *sc, int why) { pn_sched_queue_force_all(sc, (uint32_t)why); }
