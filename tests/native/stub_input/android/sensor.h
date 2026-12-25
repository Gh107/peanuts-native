// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Stand-in for the NDK's header, for input_android.c on Linux (t_two_pads.c): a device without sensors
#pragma once
#include <stdint.h>
#include <sys/types.h>
#include "looper.h"
typedef struct ASensorManager ASensorManager; typedef struct ASensorEventQueue ASensorEventQueue; typedef struct ASensor ASensor; typedef ASensor const *ASensorRef;
typedef struct { float v[3]; } ASensorVector;
typedef struct { int type; int64_t timestamp; union { float data[16]; ASensorVector acceleration, vector; }; } ASensorEvent;
enum { ASENSOR_TYPE_ACCELEROMETER = 1, ASENSOR_TYPE_GYROSCOPE = 4 };
static inline ASensorManager *ASensorManager_getInstanceForPackage(const char *p) { (void)p; return 0; }
static inline ASensor const *ASensorManager_getDefaultSensor(ASensorManager *m, int type) { (void)m, (void)type; return 0; }
static inline ASensorEventQueue *ASensorManager_createEventQueue(ASensorManager *m, ALooper *l, int id, void *cb, void *data) { (void)m, (void)l, (void)id, (void)cb, (void)data; return 0; }
static inline int ASensorManager_destroyEventQueue(ASensorManager *m, ASensorEventQueue *q) { (void)m, (void)q; return 0; }
static inline int ASensorEventQueue_registerSensor(ASensorEventQueue *q, ASensor const *s, int32_t period, int64_t latency) { (void)q, (void)s, (void)period, (void)latency; return -1; }
static inline int ASensorEventQueue_disableSensor(ASensorEventQueue *q, ASensor const *s) { (void)q, (void)s; return 0; }
static inline ssize_t ASensorEventQueue_getEvents(ASensorEventQueue *q, ASensorEvent *e, size_t n) { (void)q, (void)e, (void)n; return 0; }
