// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Stand-in for the NDK's header, for input_android.c of archive/c-reference on Linux (compare_launcher_service.c, which has the functions)
#pragma once
#include <stdint.h>
#include <sys/types.h>
#include "looper.h"
typedef struct ASensorManager ASensorManager; typedef struct ASensorEventQueue ASensorEventQueue; typedef struct ASensor ASensor; typedef ASensor const *ASensorRef;
typedef struct { float v[3]; } ASensorVector;
typedef struct { int32_t version, sensor, type, reserved0; int64_t timestamp; union { float data[16]; ASensorVector acceleration, vector; }; uint32_t flags; int32_t reserved1[3]; } ASensorEvent;
enum { ASENSOR_TYPE_ACCELEROMETER = 1, ASENSOR_TYPE_GYROSCOPE = 4 };
ASensorManager *ASensorManager_getInstanceForPackage(const char *p);
ASensor const *ASensorManager_getDefaultSensor(ASensorManager *m, int type);
ASensorEventQueue *ASensorManager_createEventQueue(ASensorManager *m, ALooper *l, int id, void *cb, void *data);
int ASensorManager_destroyEventQueue(ASensorManager *m, ASensorEventQueue *q);
int ASensorEventQueue_registerSensor(ASensorEventQueue *q, ASensor const *s, int32_t period, int64_t latency);
int ASensorEventQueue_disableSensor(ASensorEventQueue *q, ASensor const *s);
ssize_t ASensorEventQueue_getEvents(ASensorEventQueue *q, ASensorEvent *e, size_t n);
