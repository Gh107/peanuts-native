// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Stand-in for the NDK's header, for input_android.c on Linux (t_two_pads.c): no sensor, so nothing is ever waited for
#pragma once
typedef struct ALooper ALooper;
enum { ALOOPER_PREPARE_ALLOW_NON_CALLBACKS = 1 };
static inline ALooper *ALooper_prepare(int opts) { (void)opts; return 0; }
static inline int ALooper_pollOnce(int ms, int *fd, int *events, void **data) { (void)ms, (void)fd, (void)events, (void)data; return -1; }
static inline void ALooper_wake(ALooper *l) { (void)l; }
