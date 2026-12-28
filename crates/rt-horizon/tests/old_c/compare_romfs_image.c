// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/romfs_image.rs against the C it was ported from (old_romfs_image.h): made-up image files, whole ones and ones with a changed header, index, name or length,
// are opened by both: the same index, or no image and the same errno. Built and run by tests/test_romfs_image_old_c.py. It also fails when a kind of file was hardly ever made.
#ifndef _GNU_SOURCE
#define _GNU_SOURCE 1
#endif
#include <stdio.h>
#include "old_romfs_image.h"
#include "romfs_image.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

enum { MOST = 400 };
static uint8_t file[1 << 16]; static size_t len, at_index; static uint64_t count, npool;
static old_img_ent ents[MOST]; static char pool[MOST * 8];
static void head(void) { memcpy(file, "DMROMFS1", 8); uint64_t h[3] = {at_index, count * 24 + npool, count}; memcpy(file + 8, h, sizeof h); }

// A tree breadth first: every folder's children in one run, sorted by name
static void image(void) {
    static const char *const sep[] = {"", ".", "..", "\xff", "A", "~~", "0"};
    memset(ents, 0, sizeof ents); count = 1; npool = 0; at_index = 32 + R(300);
    for (size_t i = 32; i < at_index; i++) file[i] = (uint8_t)rnd();
    unsigned wide = R(8) ? 6 : 40;
    for (uint64_t k = 0; k < count; k++) {
        old_img_ent *d = &ents[k];
        if (d->type) { d->a = 32 + R((unsigned)at_index - 31); d->b = R((unsigned)(at_index - d->a) + 1); d->flags = !R(5); continue; }
        d->a = count; d->b = R(wide); if (d->b > MOST - count) d->b = MOST - count;
        for (uint64_t j = 0; j < d->b; j++) {
            old_img_ent *c = &ents[count++]; c->name = (uint32_t)npool; c->type = R(3) != 0;
            c->nlen = (uint16_t)snprintf(pool + npool, 8, "a%02x%s", (unsigned)j, sep[R(7)]); npool += c->nlen;
        }
    }
    memcpy(file + at_index, ents, count * 24); memcpy(file + at_index + count * 24, pool, npool); len = at_index + count * 24 + npool; head();
}
static uint64_t odd(void) {   // a number that may be just inside, just outside or far away
    const uint64_t at[] = {0, 1, 31, 32, at_index, count, count * 24 + npool, len, npool, UINT32_MAX, 1ull << 63, UINT64_MAX};
    return at[R(12)] + (R(3) ? 0 : R(2) ? 1 : -1ull);
}
static void damage(int kind) {
    uint64_t k = R((unsigned)count); old_img_ent *e = (old_img_ent *)(file + at_index) + k; char *names = (char *)file + at_index + count * 24;
    switch (kind) {
    case 1: { uint64_t v = odd(); memcpy(file + 8 + 8 * R(3), &v, 8); break; }
    case 2: file[R(8)] ^= (uint8_t)(1 + R(255)); break;
    case 3: e->a = R(2) ? odd() : e->a + R(5) - 2; break;
    case 4: e->b = R(2) ? odd() : e->b + R(5) - 2; break;
    case 5: e->name = R(2) ? (uint32_t)odd() : e->name + R(5) - 2; break;
    case 6: e->nlen = (uint16_t)(R(2) ? R(0x310) : e->nlen + R(5) - 2); break;
    case 7: e->type = (uint8_t)R(3); break;
    case 8: e->flags = (uint8_t)R(4); break;
    case 9: if (npool) names[R((unsigned)npool)] = "\0/.ab"[R(5)]; break;
    case 10: if (e->nlen && e->name + 2 <= npool) { e->nlen = (uint16_t)(1 + R(2)); memcpy(names + e->name, "..", e->nlen); } break;
    case 11: len = R((unsigned)len + 1); break;
    case 12: len += 1 + R(40); break;
    case 13: { old_img_ent *o = (old_img_ent *)(file + at_index) + R((unsigned)count), t = *o; *o = *e; *e = t; break; }
    case 14: { uint64_t n = count - 1; memcpy(file + 24, &n, 8); break; }   // the last entry becomes names
    case 15: if (count > 1) { at_index += 24; count--; head(); } break;       // and the first one data
    }
}

static void put(const char *path) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600); if (fd < 0 || write(fd, file, len) != (ssize_t)len || close(fd)) { perror(path); exit(2); }
}
static int next_fd(void) { int fd = open("/dev/null", O_RDONLY); close(fd); return fd; }
static int compare(const char *path) {   // 1 when both opened it
    int fd = next_fd();
    errno = 0; old_romfs_img *a = old_romfs_image_open(path); int ea = errno; errno = 0; romfs_img *b = romfs_image_open(path); int eb = errno;
    SAME(!a == !b, "%s: opened %d and %d (errno %d and %d)", path, !!a, !!b, ea, eb);
    if (!a && !b) SAME(ea == eb && ea, "%s: errno %d and %d", path, ea, eb);
    int both = a && b;
    if (both) {
        SAME(a->n == b->n && a->damaged == b->damaged && !b->aux && !b->aux_free, "%s: %llu entries and %llu", path, (unsigned long long)a->n, (unsigned long long)b->n);
        SAME((const char *)b->e + b->n * 24 == b->names, "%s: the names follow the entries", path);
        SAME(a->n != b->n || !memcmp(a->e, b->e, len - at_index), "%s: another index", path);
        uint8_t x[8], y[8]; SAME(old_romfs_image_read(a->fd, x, 8, 0) == 1 && romfs_image_read(b->fd, y, 8, 0) == 1 && !memcmp(x, y, 8), "%s: the descriptor", path);
    }
    old_romfs_image_close(a); romfs_image_close(b);
    SAME(next_fd() == fd, "%s: a descriptor is left open", path);
    return both;
}

static void *freed; static void on_free(void *aux) { freed = aux; }
static void closing(const char *path) {
    romfs_img shared = {.fd = -2, .aux_free = on_free}; romfs_image_close(&shared); SAME(freed == &shared, "a shared image goes to its aux_free whole");
    romfs_img *m = calloc(1, sizeof *m); int fd = open(path, O_RDONLY), aux; *m = (romfs_img){.fd = fd, .e = malloc(24), .aux = &aux, .aux_free = on_free};
    romfs_image_close(m); SAME(freed == &aux && fcntl(fd, F_GETFD) < 0 && errno == EBADF, "a NUP image's state goes with it");
    romfs_image_close(NULL);
}
static void reads(const char *path) {
    int fd = open(path, O_RDONLY), wr = open(path, O_WRONLY); uint8_t a[64], b[64];
    for (int i = 0; i < 4000; i++) {
        size_t n = R(65); off_t off = R(8) ? (off_t)R((unsigned)len + 8) : -(off_t)R(9); int f = R(20) ? fd : R(2) ? wr : -1;
        memset(a, 1, 64); memset(b, 1, 64); errno = 0; int ra = old_romfs_image_read(f, a, n, off), ea = errno; errno = 0; int rb = romfs_image_read(f, b, n, off);
        SAME(ra == rb && ea == errno && !memcmp(a, b, 64), "%zu bytes from %lld: %d errno %d, and %d errno %d", n, (long long)off, ra, ea, rb, errno);
    }
    errno = 0; SAME(!romfs_image_read(fd, (void *)16, 8, 0) && errno == EFAULT, "a page nothing is mapped at is EFAULT (errno %d)", errno);
    close(fd); close(wr);
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    char path[1024]; snprintf(path, sizeof path, "%s/RomFS.img", argv[1]);
    int opened[16] = {0}, refused[16] = {0};
    for (int i = 0; i < 24000; i++) {
        int kind = i % 16; image(); damage(kind); if (kind && !R(6)) damage(1 + R(13));
        put(path);
        if (compare(path)) opened[kind]++; else refused[kind]++;
    }
    SAME(opened[0] == 1500, "%d of 1500 whole images opened", opened[0]);
    for (int k = 1; k < 16; k++) if (refused[k] < 100) SAME(0, "damage %d was refused only %d times", k, refused[k]);
    // an index that begins inside the header, whose count is then the root's first child
    at_index = 24; count = 1; npool = 0; len = 48; memset(file, 0, len); head(); put(path); SAME(!compare(path), "an index inside the header");
    image(); put(path);
    reads(path); closing(path);
    compare(argv[1]); compare("/dev/null"); compare(""); snprintf(path, sizeof path, "%s/none", argv[1]); compare(path);
    if (failed) { printf("%d differences\n", failed); return 1; }
    puts("romfs_image: as the old C"); return 0;
}
