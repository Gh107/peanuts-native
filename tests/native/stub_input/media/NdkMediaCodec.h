// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Stand-in for the NDK's header, for input_android.c of archive/c-reference on Linux (compare_launcher_service.c): no decoder
#pragma once
#include <stddef.h>
typedef struct AMediaCodec AMediaCodec; typedef int media_status_t;
static inline AMediaCodec *AMediaCodec_createDecoderByType(const char *t) { (void)t; return 0; }
static inline media_status_t AMediaCodec_getName(AMediaCodec *c, char **n) { (void)c, (void)n; return -1; }
static inline void AMediaCodec_releaseName(AMediaCodec *c, char *n) { (void)c, (void)n; }
static inline media_status_t AMediaCodec_delete(AMediaCodec *c) { (void)c; return 0; }
