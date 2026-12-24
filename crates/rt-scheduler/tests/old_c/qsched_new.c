// SPDX-License-Identifier: GPL-3.0-only
// Today's scheduler (rt-scheduler's, behind vka_qsched.h), for compare_qsched.c
#include "../../../../engine/gfx/vk_android/vka_qsched.h"
#define SIDE(name) new_##name
#define EVENTS_FREE pn_sched_queue_events_free(&sc.events)
#define F_LO sc.fences.lo
#define F_SIG sc.fences.sig
#define F_NDEF sc.fences.ndeferred
#define F_NMARK sc.fences.nmark
#define F_WHOLE(f) pn_sched_queue_fence_whole(&sc.fences, f)
#define E_N sc.events.n
#define E_CAP sc.events.cap
#define E_PEAK sc.events.peak
#define SUB_T PnQueueSub
#define W(s) (s)->sub
#define RUN_T bool
#define WORD_T size_t
#define INIT sc = (qs){QS_CALLBACKS}
#define CPU_EVENT(w) pn_sched_queue_cpu_event(&sc, (size_t)(w))
#include "qsched_side.h"
