// SPDX-License-Identifier: GPL-3.0-only
// A movie's Vorbis sound as a game asks for it: movie::Decoder's take-overs of the Rust library (crates/rt-horizon/src/host_os/movie.rs), by the names the loader finds them
// by, with the real stb_vorbis. No game data: a synthetic stream of one channel, both block sizes as given and an all-zero residue, made as a demuxer hands it over (the
// identification and setup headers, then raw audio packets). Built by tests/test_movie_streams.py; everything the sound does not need is left out of the link.
#define _GNU_SOURCE
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("wrong (line %d): ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// ---- The movie library ----
typedef struct { uint8_t *data; size_t cap; int off, size; } buffer;
typedef struct { buffer csd[2]; } media;
static void set_data(buffer *b, void *p, size_t cap) { b->data = p; b->cap = cap; }
static void set_range(buffer *b, int off, int size) { b->off = off; b->size = size; }
static void *data(const buffer *b) { return b->data + b->off; }
static size_t capacity(const buffer *b) { return b->cap; }
static size_t size(const buffer *b) { return (size_t)b->size; }
static void set_int(void *m, const char *k, int v) { (void)m, (void)k, (void)v; }
static void set_rect(void *m, const char *k, int l, int t, int r, int b) { (void)m, (void)k, (void)l, (void)t, (void)r, (void)b; }
static int find_int(const void *m, const char *k, int *v) { (void)m, (void)k, (void)v; return 0; }
static int find_buffer(media *m, const char *k, buffer **b) { if (strncmp(k, "csd-", 4)) return 0; *b = &m->csd[k[4] - '0']; return 1; }
static void signal_event(void *e) { (void)e; }
static const void *vtable[4];
void *guest_sym(const char *n) {
    static const struct { const char *name; void *p; } of[] = {
        {"_ZTVN5movie7DecoderE", vtable}, {"_ZN5movie6Buffer18SetDataAndCapacityEPvm", set_data}, {"_ZN5movie6Buffer8SetRangeEii", set_range}, {"_ZNK5movie6Buffer4DataEv", data},
        {"_ZNK5movie6Buffer8CapacityEv", capacity}, {"_ZNK5movie6Buffer4SizeEv", size}, {"_ZN5movie9MediaData8SetInt32EPKci", set_int}, {"_ZN5movie9MediaData7SetRectEPKciiii", set_rect},
        {"_ZNK5movie9MediaData9FindInt32EPKcPi", find_int}, {"_ZNK5movie9MediaData10FindBufferEPKcPPNS_6BufferE", find_buffer}, {"_ZN2nn2os11SignalEventEPNS0_9EventTypeE", signal_event},
    };
    for (size_t i = 0; i < sizeof of / sizeof *of; i++) if (!strcmp(of[i].name, n)) return of[i].p;
    return NULL;
}

// ---- The host ----
uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec; }
void dm_host_lock(pthread_mutex_t *m) { pthread_mutex_lock(m); }
void dm_host_work_add(int n) { (void)n; }
void dm_host_helper_qos(int q) { (void)q; }
void plat_thread_set_name(const char *n) { (void)n; }
int plat_mem_read(uint64_t at, void *to, size_t n) { (void)at, (void)to, (void)n; return -1; }
void *dm_guest_thread_spawn(void (*f)(void *), void *a, int prio, size_t stack) { (void)f, (void)a, (void)prio, (void)stack; return NULL; }

// ---- movie::Decoder ----
extern const struct { const char *name; void *function; const char *why; } pn_hle_movie_force[25];
static void *hook(const char *name) {
    for (int i = 0; i < 25; i++) if (!strcmp(pn_hle_movie_force[i].name, name)) return pn_hle_movie_force[i].function;
    printf("no hook %s\n", name); exit(1);
}
#define CALL(ret, name, types, ...) ((ret (*) types)hook(name))(__VA_ARGS__)
typedef struct { void *self[2]; } decoder;
static void make(decoder *d, uint8_t *id, int nid, uint8_t *setup, int nsetup) {
    CALL(void, "_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi", (void **, int, int, int, int), d->self, 5, 1, 1, 0);
    media m = {{{id, (size_t)nid, 0, nid}, {setup, (size_t)nsetup, 0, nsetup}}};
    CHECK(!CALL(int, "_ZN5movie7Decoder9ConfigureEPNS_9MediaDataE", (void **, void *), d->self, &m), "Configure");
    CHECK(!CALL(int, "_ZN5movie7Decoder5StartEv", (void **), d->self), "Start");
}
static void flush(decoder *d) { CHECK(!CALL(int, "_ZN5movie7Decoder5FlushEv", (void **), d->self), "Flush"); }
static void end(decoder *d) { CALL(void, "_ZN5movie7DecoderD2Ev", (void **), d->self); }
static int packet(decoder *d, const uint8_t *p, int n) {   // one packet: the samples its output has, 0 without one
    int i = -1, left; int64_t t; uint32_t f; buffer in = {0};
    CHECK(!CALL(int, "_ZN5movie7Decoder23AcquireInputBufferIndexEPiS1_", (void **, int *, int *), d->self, &i, &left), "an input");
    CALL(int, "_ZN5movie7Decoder14GetInputBufferEiPNS_6BufferE", (void **, int, void *), d->self, i, &in);
    memcpy(in.data, p, (size_t)n);
    CHECK(!CALL(int, "_ZN5movie7Decoder24SendInputBufferForDecodeEiiilj", (void **, int, int, int, int64_t, uint32_t), d->self, i, 0, n, 7, 0), "Send");
    if (CALL(int, "_ZN5movie7Decoder24AcquireOutputBufferIndexEPiPlPjS1_", (void **, int *, int64_t *, uint32_t *, int *), d->self, &i, &t, &f, &left)) return 0;
    static uint8_t pcm[8192 * 16]; buffer out = {pcm, sizeof pcm, 0, 0};
    CHECK(t == 7 && !CALL(int, "_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferE", (void **, int, void *), d->self, i, &out), "the output");
    CALL(int, "_ZN5movie7Decoder24ReleaseOutputBufferIndexEi", (void **, int), d->self, i);
    return out.size / 2;
}

// ---- The stream ----
typedef struct { uint8_t data[256]; int bits; } vpkt;
static int size_of(const vpkt *p) { return (p->bits + 7) / 8; }
static void put(vpkt *p, uint32_t v, int n) { for (int i = 0; i < n; i++, p->bits++) p->data[p->bits / 8] |= (uint8_t)((v >> i & 1) << (p->bits % 8)); }   // the lowest bit first
static void puts_of(vpkt *p, const uint32_t (*f)[2], size_t n) { for (size_t i = 0; i < n; i++) put(p, f[i][0], (int)f[i][1]); }
#define PUT(p, ...) do { static const uint32_t f_[][2] = { __VA_ARGS__ }; puts_of(p, f_, sizeof f_ / sizeof *f_); } while (0)
static void head(vpkt *p, int type) { put(p, (uint32_t)type, 8); for (int i = 0; i < 6; i++) put(p, (uint8_t)"vorbis"[i], 8); }
static void stream(vpkt *id, vpkt *setup, int blocksizes, int modes) {   // blocksizes 0x66: both 64; 0x86: 64 and 256; a mode a window size
    head(id, 1);
    PUT(id, {0, 32}, {1, 8}, {48000, 32}, {0, 32}, {0, 32}, {0, 32});
    put(id, (uint32_t)blocksizes, 8); put(id, 1, 8);
    head(setup, 5);
    PUT(setup, {1, 8}, {0x564342, 24}, {1, 16}, {1, 24}, {0, 7}, {0, 4},                                     // two codebooks of one entry, the second a vector
        {0x564342, 24}, {1, 16}, {1, 24}, {0, 7}, {1, 4}, {788u << 21 | 1, 32}, {0, 32}, {0, 4}, {0, 1}, {0, 1},
        {0, 6}, {0, 16}, {0, 6}, {1, 16}, {0, 5}, {0, 2}, {5, 4}, {0, 6},                                     // a time configuration, floor 1 without partitions
        {0, 16}, {0, 24}, {32, 24}, {31, 24}, {0, 6}, {0, 8}, {1, 3}, {0, 1}, {1, 8},                         // residue 0
        {0, 6}, {0, 16}, {0, 1}, {0, 1}, {0, 2}, {0, 8}, {0, 8}, {0, 8});                                     // a mapping
    put(setup, (uint32_t)modes - 1, 6);
    for (int m = 0; m < modes; m++) { put(setup, (uint32_t)m, 1); put(setup, 0, 16); put(setup, 0, 16); put(setup, 0, 8); }
    put(setup, 1, 1);
}
static void sound(vpkt *p, int modes, int is_long, int prev_long, int next_long) {   // the window flags are only in a long window's packet
    put(p, 0, 1);
    if (modes > 1) { put(p, (uint32_t)is_long, 1); if (is_long) { put(p, (uint32_t)prev_long, 1); put(p, (uint32_t)next_long, 1); } }
    PUT(p, {1, 1}, {255, 8}, {255, 8}, {0, 1}, {0, 32});
}

int main(void) {
    static vpkt id, setup, one; decoder d;
    stream(&id, &setup, 0x66, 1); sound(&one, 1, 0, 0, 0);
    make(&d, id.data, size_of(&id), setup.data, size_of(&setup));
    // a Flush (a seek, or a movie that loops) must not end the sound: before, stb_vorbis_flush_pushdata left the decoder searching for a page and it gave no sample again
    for (int run = 0; run < 3; run++) {
        CHECK(!packet(&d, one.data, size_of(&one)), "run %d: the first packet only primes the overlap", run);
        for (int i = 0; i < 8; i++) { int n = packet(&d, one.data, size_of(&one)); CHECK(n == 32, "run %d, packet %d gives 32 samples: %d", run, i, n); }
        flush(&d); if (run) flush(&d);
    }
    end(&d);

    // at a window change each packet leaves with (previous blocksize + its blocksize) / 4 samples, where stb_vorbis gives 176 and 32 for a long window before a short one and it
    static vpkt id2, setup2, p[11]; static const int window[11] = { 256, 256, 256, 64, 64, 256, 256, 64, 256, 64, 256 };
    stream(&id2, &setup2, 0x86, 2);
    for (int i = 0; i < 11; i++) sound(&p[i], 2, window[i] == 256, i && window[i - 1] == 256, i == 10 || window[i + 1] == 256);
    make(&d, id2.data, size_of(&id2), setup2.data, size_of(&setup2));
    for (int run = 0; run < 2; run++) {
        CHECK(!packet(&d, p[0].data, size_of(&p[0])), "the first packet");
        for (int i = 1; i < 11; i++) { int n = packet(&d, p[i].data, size_of(&p[i])); CHECK(n == (window[i - 1] + window[i]) / 4, "packet %d: %d samples", i, n); }
        flush(&d);
    }
    // samples kept across a change do not survive a Flush
    for (int i = 0; i < 3; i++) packet(&d, p[i].data, size_of(&p[i]));
    flush(&d);
    CHECK(!packet(&d, p[0].data, size_of(&p[0])) && packet(&d, p[1].data, size_of(&p[1])) == 128, "after a Flush in the middle");
    // a packet that fits no page is left out, the longest one that does goes in, and the sound goes on
    uint8_t *big = calloc(1, 65025);
    packet(&d, big, 65025); packet(&d, big, 65024); packet(&d, p[1].data, size_of(&p[1]));
    CHECK(packet(&d, p[2].data, size_of(&p[2])) > 0, "the sound goes on");
    free(big); end(&d);

    // headers longer than a page are refused, with nothing written past the pages' buffer
    static const int lengths[] = { 65024, 65025, 194564, 194565, 200000, 4 << 20 };
    for (size_t i = 0; i < sizeof lengths / sizeof *lengths; i++) for (int k = 0; k < 2; k++) {
        uint8_t *lng = calloc(1, (size_t)lengths[i]); const vpkt *of = k ? &setup : &id;
        memcpy(lng, of->data, sizeof of->data);
        make(&d, k ? id.data : lng, k ? size_of(&id) : lengths[i], k ? lng : setup.data, k ? lengths[i] : size_of(&setup));
        packet(&d, one.data, size_of(&one));
        if (lengths[i] > 65024) CHECK(!packet(&d, one.data, size_of(&one)), "header %d of %d bytes", k, lengths[i]);
        end(&d); free(lng);
    }
    printf("movie sound: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
