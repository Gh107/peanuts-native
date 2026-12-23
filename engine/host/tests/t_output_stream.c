// hle_audio.c unit test (silent sink): SDK 21's OutputStream on the host's AudioOut. A write of interleaved float frames becomes one 16-bit interleaved block,
// the free frame count is the capacity less the frames queued, played blocks come back (the release event fires) and the count recovers; a purge after a stop
// drops what was queued; the states are 0 not open, 1 stopped, 2 started.
#include "t_audio_linux.h"
#include <time.h>
__thread _Atomic int dm_host_work;   // defined by the graphics host in a full build
uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec; }
static struct { const void *k; void *v; } om[8];
void *objmap_get(const void *k) { for (int i = 0; i < 8; i++) if (om[i].k == k) return om[i].v; return NULL; }
void objmap_put(const void *k, void *v) { for (int i = 0; i < 8; i++) if (!om[i].k) { om[i].k = k; om[i].v = v; return; } }
void *objmap_del(const void *k) { for (int i = 0; i < 8; i++) if (om[i].k == k) { om[i].k = 0; return om[i].v; } return NULL; }
static _Atomic int g_sig;
void hle_signal_system_event(void *g) { (void)g; atomic_fetch_add_explicit(&g_sig, 1, memory_order_seq_cst); }
void hle_bind_system_event(void *g, int autoclear) { (void)g; (void)autoclear; }
module_t *module_of(const void *p) { (void)p; return NULL; }
int dm_guest_as_contains(uintptr_t a) { (void)a; return 0; }
void dm_host_helper_qos(plat_qos_t q) { (void)q; }

#define FAIL(...) do { printf("FAIL " __VA_ARGS__); puts(""); return 1; } while (0)
int main(void) {
    enum { CAP = 4800, FRAMES = 960 };   // capacity 100 ms, writes of 20 ms
    char stream[0x350] = {0}, other[0x350] = {0}, ev[64], name[0x100];
    h_os_DefaultDev(name);
    if (!name[0]) FAIL("no default virtual device name");
    if (h_os_State(stream) != OS_NONE) FAIL("state of a stream never opened");
    int32_t fmt[3] = {OS_FLOAT, 2, 48000}, bad[3] = {OS_FLOAT, 2, 44100};
    if (h_os_Open(stream, ev, NULL, 0, name, fmt, CAP, CAP - FRAMES, 0)) FAIL("open");
    if (h_os_State(stream) != OS_STOPPED || h_os_Free(stream) != CAP) FAIL("after open: state %d, free %d", h_os_State(stream), h_os_Free(stream));
    if (!h_os_Open(other, NULL, NULL, 0, name, bad, CAP, 0, 0) || h_os_State(other) != OS_NONE) FAIL("a 44.1 kHz stream opened");

    // interleaved float, as the game writes it (Xenoblade Chronicles 2's Switch 2 program; read as planar, all its sound came out an octave low): the block keeps the order, scaled to 16 bits and clamped
    static float pcm[2 * FRAMES];
    for (int i = 0; i < FRAMES; i++) { pcm[2 * i] = (float)i / FRAMES; pcm[2 * i + 1] = i == 1 ? 2.0f : -0.5f; }
    if (h_os_Write(stream, pcm, FRAMES) != FRAMES) FAIL("write");
    if (h_os_Free(stream) != CAP - FRAMES) FAIL("free after one write: %d", h_os_Free(stream));
    ostream *o = os_of(stream); aout *a = ao(o->key);
    oblock *k = (oblock *)a->q[0];
    if (k->b.size != FRAMES * 2 * 2 || k->pcm[0] != 0 || k->pcm[1] != -16383 || k->pcm[3] != 32767 || k->pcm[2 * 480] != (int16_t)(0.5f * 32767.0f))
        FAIL("block layout: size %llu, %d %d %d %d", (unsigned long long)k->b.size, k->pcm[0], k->pcm[1], k->pcm[3], k->pcm[960]);
    for (int i = 1; i < CAP / FRAMES; i++) if (h_os_Write(stream, pcm, FRAMES) != FRAMES) FAIL("write %d", i);
    if (h_os_Free(stream) != 0 || h_os_Write(stream, pcm, FRAMES) != 0) FAIL("a full stream took more frames");

    // started, the silent sink plays the 100 ms in real time: the frames come back and the event fired
    if (h_os_Start(stream) || h_os_State(stream) != OS_STARTED) FAIL("start");
    if (atomic_load(&g_sig)) FAIL("a full stream's start signalled its event");
    uint64_t t0 = now_ns();
    while (h_os_Free(stream) != CAP && now_ns() - t0 < 5000000000ull) usleep(2000);
    uint64_t ms = (now_ns() - t0) / 1000000;
    if (h_os_Free(stream) != CAP) FAIL("frames not played back in 5 s: free %d", h_os_Free(stream));
    if (ms < 60) FAIL("100 ms of frames played in %llu ms", (unsigned long long)ms);
    if (!atomic_load(&g_sig)) FAIL("no release event");

    // stopped with frames queued, a purge drops them
    if (h_os_Write(stream, pcm, FRAMES) != FRAMES || h_os_Write(stream, pcm, FRAMES) != FRAMES) FAIL("write after playing");
    h_os_Stop(stream);
    if (h_os_State(stream) != OS_STOPPED) FAIL("stop");
    h_os_Purge(stream);
    if (h_os_Free(stream) != CAP) FAIL("purge left %d frames queued", CAP - h_os_Free(stream));
    h_os_Close(stream);
    if (h_os_State(stream) != OS_NONE) FAIL("state after close");

    // channel counts: 1 to 8 open and play; more is refused (the silent sink's scratch holds 8 channels, a 12-channel output wrote past it), as is 65538 (2 once cut to 16 bits)
    uint8_t g12[64] = {0}, p12[8] = {0}; *(uint16_t *)(p12 + 4) = 12;
    if (!h_au_Open(g12, NULL, "DeviceOut", p12)) { h_au_Start(g12); usleep(20000); FAIL("a 12-channel AudioOut opened"); }
    int bad_ch[] = {0, 12, 65538}, sig = atomic_load(&g_sig);
    for (int i = 0; i < 3; i++) {
        int32_t f[3] = {OS_FLOAT, bad_ch[i], 48000}; char s[0x350] = {0};
        if (!h_os_Open(s, NULL, NULL, 0, name, f, CAP, 0, 0)) { h_os_Start(s); usleep(20000); FAIL("a %d-channel OutputStream opened", bad_ch[i]); }
    }
    for (int ch = 1; ch <= 8; ch += 7) {
        int32_t f[3] = {OS_FLOAT, ch, 48000}; char s[0x350] = {0};
        if (h_os_Open(s, ev, NULL, 0, name, f, CAP, 0, 0) || h_os_Start(s)) FAIL("a %d-channel OutputStream did not open", ch);
        if (h_os_StartN((void *const[]){s}, 1) || atomic_load(&g_sig) != ++sig) FAIL("an empty stream's start signals once, not when started again: %d, expected %d", atomic_load(&g_sig), sig);
        usleep(20000); h_os_Stop(s); h_os_Close(s);
    }
    printf("OutputStream: 100 ms played in %llu ms, %d release events\n", (unsigned long long)ms, atomic_load(&g_sig));
    return 0;
}
