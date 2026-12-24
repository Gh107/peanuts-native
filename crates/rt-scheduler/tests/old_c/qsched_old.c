// SPDX-License-Identifier: GPL-3.0-only
// The scheduler as it was in C (old_qsched.h), for compare_qsched.c
#include "old_qsched.h"
#define SIDE(name) old_##name
#define EVENTS_FREE qs_ev_free(&sc)
#define F_LO sc.lo
#define F_SIG sc.sig
#define F_NDEF (uint64_t)sc.ndef
#define F_NMARK (uint64_t)sc.nmark
#define F_WHOLE(f) qs_whole(&sc, f)
#define E_N sc.nev
#define E_CAP sc.evcap
#define E_PEAK sc.evpeak
#define SUB_T qs_sub
#define W(s) (*(s))
#define RUN_T int
#define WORD_T volatile uint32_t *
#define INIT (void)0
#define CPU_EVENT(w) qs_gw_cpu(&sc, w)
#include "qsched_side.h"
