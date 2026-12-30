// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Stand-in for the NDK's header, for input_android.c of archive/c-reference on Linux (compare_launcher_service.c, which has the functions)
#pragma once
typedef struct ALooper ALooper;
enum { ALOOPER_PREPARE_ALLOW_NON_CALLBACKS = 1 };
ALooper *ALooper_prepare(int opts);
int ALooper_pollOnce(int ms, int *fd, int *events, void **data);
void ALooper_wake(ALooper *l);
