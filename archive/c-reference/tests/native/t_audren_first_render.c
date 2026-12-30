// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Two threads render for the first time at once (tests/test_audren_old_c.py): the host's render thread, and a game that also renders by itself. Whoever is first looks the SDK's
// functions up and sets the DeviceSink ID of its layout; the first full command list then shows the real one (SDK 4: 0xf). The other thread, late in its own look, must not set it
// again after that: no later list would have a sink, and the game would be silent. The late thread stands still in the middle of its look until the other one has rendered.
#include "engine/host/hle.h"
#include <assert.h>
#include "engine/host/hle_audren.c"
int dm_audren_served(void) { return 0; }

static const char GENERATE[] = "_ZN2nn5audio6server17AudioRenderSystem15GenerateCommandEPvm";   // looked up before the ID is set
static __thread int late;
static _Atomic int waiting, rendered;
static void pause_ms(int ms) { struct timespec t = {0, ms * 1000000L}; nanosleep(&t, NULL); }

static int32_t mix[2 * 240];
_Alignas(8) static uint8_t list[0x20 + 5 * 0x40 + 0x130];   // an SDK 4 list: five commands, then DeviceSink
static uint8_t *command(uint8_t *q, int id, int size) {
    uint32_t magic = 0xcafebabe; int16_t n = (int16_t)size, d = (int16_t)id;
    memcpy(q, &magic, 4); memcpy(q + 4, &n, 2); memcpy(q + 6, &d, 2);
    q[0x10] = 1;
    return q + size;
}
static void build(void) {
    uint32_t count = 6, samples = 240, rate = 48000, inputs = 2; const int32_t *at = mix;
    for (int i = 0; i < 480; i++) mix[i] = 1000;
    memcpy(list + 4, &count, 4); memcpy(list + 8, &at, 8); memcpy(list + 0x14, &samples, 4); memcpy(list + 0x18, &rate, 4);
    uint8_t *q = list + 0x20;
    for (int i = 0; i < 5; i++) q = command(q, 6, 0x40);
    memcpy(q + 0x120, &inputs, 4); q[0x125] = 1;
    command(q, 0xf, 0x130);
}

static int sdk_one(void *sys) { (void)sys; return 1; }
static uint8_t *sdk_cbuf(void *sys) { (void)sys; return list; }
static size_t sdk_size(void *sys) { (void)sys; return sizeof list; }
static size_t sdk_generate(void *sys, void *cl, size_t n) { (void)sys; (void)cl; return n; }
static void sdk_nothing(void *p) { (void)p; }
static void sdk_tmax(void *proc, uint32_t t) { (void)proc; (void)t; }
static void sdk_setup(void *proc, const void *cl, size_t n) { (void)proc; (void)cl; (void)n; }
void *guest_sym(const char *name) {
    if (!strcmp(name, GENERATE)) {
        if (late) {
            atomic_store(&waiting, 1);
            for (int i = 0; i < 40 && !atomic_load(&rendered); i++) pause_ms(10);   // (the other one may be waiting for this one: then it goes on)
        }
        return sdk_generate;
    }
    if (strstr(name, "GetExecutionModeEv") || strstr(name, "GetRenderingDeviceEv")) return sdk_one;
    if (strstr(name, "GetCommandBufferWorkBufferEv")) return sdk_cbuf;
    if (strstr(name, "GetCommandBufferWorkBufferSizeEv")) return sdk_size;
    if (strstr(name, "SdkMutexType4Lock") || strstr(name, "SdkMutexType6Unlock") || strstr(name, "CommandListProcessor7Process")) return sdk_nothing;
    if (strstr(name, "SetProcessTimeMax")) return sdk_tmax;
    if (strstr(name, "CommandListProcessor5Setup")) return sdk_setup;
    return NULL;
}
void *objmap_get(const void *key) { (void)key; return NULL; }
void objmap_put(const void *key, void *value) { (void)key; (void)value; }
void *objmap_del(const void *key) { (void)key; return NULL; }
void *dm_guest_thread_spawn(void (*fn)(void *), void *arg, int prio, size_t stack) { (void)fn; (void)arg; (void)prio; (void)stack; return NULL; }
void dm_guest_thread_join(void *tt) { (void)tt; }
uint64_t now_ns(void) { return 0; }
module_t *module_of(const void *p) { (void)p; return NULL; }
__thread _Atomic int dm_host_work;
void *dm_pcmout_open(int ch) { (void)ch; return NULL; }
void dm_pcmout_close(void *k) { (void)k; }
void dm_pcmout_start(void *k) { (void)k; }
unsigned dm_pcmout_depth(void *k) { (void)k; return PN_AUDIO_DEPTH_DEFAULT_MIN; }
int dm_pcmout_append(void *k, void *b) { (void)k; (void)b; return 0; }
void *dm_pcmout_released(void *k) { (void)k; return NULL; }
void dm_pcmout_wait(void *k, int ms) { (void)k; (void)ms; }
void hle_bind_system_event(void *ev, int ac) { (void)ev; (void)ac; }
void hle_clear_system_event(void *ev) { (void)ev; }
uint32_t hle_dup_readable_handle(uint32_t h) { return h; }

static uint8_t object[1], state[1], sys[0x200];
static void *game(void *arg) {   // a game that renders by itself, late in its look
    (void)arg;
    late = 1;
    assert(ar_exec(sys) == RES_OK);
    return NULL;
}
int main(void) {
    build();
    ar_t *a = &g_ar[0];
    a->handle[0] = object, a->handle[1] = state, a->sys = sys;
    atomic_store(&a->open, 1);
    pthread_t t;
    assert(!pthread_create(&t, NULL, game, NULL));
    while (!atomic_load(&waiting)) pause_ms(1);
    t_ar = a;
    render_lock();   // as render_main holds it
    assert(ar_exec(sys) == RES_OK && a->frame_n == 240);
    render_unlock();
    atomic_store(&rendered, 1);
    pthread_join(t, NULL);
    a->frame_n = 0;
    assert(ar_exec(sys) == RES_OK);
    printf("DeviceSink ID %#x, %d samples after both rendered\n", (unsigned)g_lists.sink_id, a->frame_n);
    return g_lists.sink_id != 0xf || a->frame_n != 240 || a->frame[0] == 0;
}
