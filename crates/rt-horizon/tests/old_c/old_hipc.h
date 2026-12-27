// SPDX-License-Identifier: GPL-3.0-only
// The request reader and the answer of engine/host/hle_sf.c SendSyncRequest as they were in C, for compare_hipc.c. Not built into any host. The sessions, the services
// and the log lines are left out: what each line said is the message's kind here.
#pragma once
#include <stdint.h>
#include <string.h>
typedef struct { uint64_t addr, size; } sf_buf;
typedef struct {
    unsigned type, ndw, obj, cmd, ver, magic; int dom;
    size_t in, nin;
    sf_buf a[4], b[4], x[4], c[4]; int na, nb, nx, nc;
    uint32_t copy_in[8]; int ncopy_in;
} old_req;
enum { OLD_COMMAND, OLD_TOO_LONG, OLD_CLOSE, OLD_OTHER_TYPE, OLD_CLOSE_OBJECT, OLD_NO_COMMAND };

static int old_read(uint32_t *m, uint64_t size, int domain, old_req *rq) {
    uint8_t *base = (uint8_t *)m;
    memset(rq, 0, sizeof *rq);
    unsigned type = m[0] & 0xffff, nx = m[0] >> 16 & 15, nabw = (m[0] >> 20 & 15) + (m[0] >> 24 & 15) + (m[0] >> 28 & 15), ndw = m[1] & 0x3ff;
    uint32_t *p = m + 2;
    uint32_t *copies = NULL; unsigned ncopies = 0;
    if (m[1] >> 31) { uint32_t sh = *p++; p += (sh & 1 ? 2 : 0); copies = p; ncopies = sh >> 1 & 15; p += (sh >> 1 & 15) + (sh >> 5 & 15); }
    uint32_t *desc = p;   // X, then A, B, W descriptors
    p += nx * 2 + nabw * 3;
    size_t data = (size_t)((uint8_t *)p - base), cm = (data + 15) & ~(size_t)15;
    int dom = domain && (type == 4 || type == 6);
    unsigned dtype = dom ? base[cm] : 1, obj = dom ? *(uint32_t *)(base + cm + 4) : 0;
    size_t hin = cm + (dom ? 16 : 0);
    rq->type = type; rq->ndw = ndw; rq->dom = dom; rq->obj = obj;
    if (hin + 16 > size || data + ndw * 4 > size) return OLD_TOO_LONG;
    uint32_t magic = *(uint32_t *)(base + hin), ver = *(uint32_t *)(base + hin + 4), cmd = *(uint32_t *)(base + hin + 8);
    rq->magic = magic; rq->ver = ver; rq->cmd = cmd;
    if (type == 2) return OLD_CLOSE;
    if (type != 4 && type != 6) return OLD_OTHER_TYPE;
    if (dtype == 2) return OLD_CLOSE_OBJECT;
    if (magic != 0x49434653) return OLD_NO_COMMAND;
    size_t raw = hin + 16, raw_end = data + ndw * 4;
    if (dom) { size_t pay = *(uint16_t *)(base + cm + 2); if (cm + 16 + pay < raw_end) raw_end = cm + 16 + pay; }
    rq->in = raw; rq->nin = raw_end > raw ? raw_end - raw : 0;
    for (unsigned k = 0; k < ncopies && k < 8; k++) rq->copy_in[rq->ncopy_in++] = copies[k];
    uint32_t *q = desc;
    for (unsigned k = 0; k < nx; k++, q += 2)
        if (k < 4) rq->x[rq->nx++] = (sf_buf){q[1] | (uint64_t)(q[0] >> 12 & 15) << 32 | (uint64_t)(q[0] >> 6 & 7) << 36, q[0] >> 16};
    unsigned na = m[0] >> 20 & 15, nb = m[0] >> 24 & 15;
    for (unsigned k = 0; k < na + nb; k++, q += 3) {
        sf_buf b = {q[1] | (uint64_t)(q[2] >> 28 & 15) << 32 | (uint64_t)(q[2] >> 2 & 7) << 36, q[0] | (uint64_t)(q[2] >> 24 & 15) << 32};
        if (k < na) { if (rq->na < 4) rq->a[rq->na++] = b; } else if (rq->nb < 4) rq->b[rq->nb++] = b;
    }
    unsigned cf = m[1] >> 10 & 15, nc = cf == 2 ? 1 : cf > 2 ? cf - 2 : 0;   // receive list: after the data words
    uint32_t *c = (uint32_t *)(base + data) + ndw;
    for (unsigned k = 0; k < nc && (uint8_t *)(c + 2) <= base + size; k++, c += 2)
        if (k < 4) rq->c[rq->nc++] = (sf_buf){c[0] | (uint64_t)(c[1] & 0xffff) << 32, c[1] >> 16};
    return OLD_COMMAND;
}

static uint64_t old_seen(unsigned obj, unsigned cmd) {
    unsigned key = (obj & 0xff) << 16 | (cmd & 0xffff);
    return 1ull << ((key * 2654435761u) >> 26);
}

static size_t old_answer(uint32_t *m, uint64_t size, int dom, uint32_t ver, uint32_t res, uint32_t copy, uint32_t move, uint32_t child, uint32_t value, const uint8_t *rout, size_t rnout) {
    uint8_t *base = (uint8_t *)m;
    size_t end = size < 0x1000 ? size : 0x1000, dw = copy || move ? 0x10 : 8;
    memset(base, 0, end);
    m[1] = (uint32_t)((end - dw) / 4 < 0x3ff ? (end - dw) / 4 : 0x3ff);
    if (copy) { m[1] |= 1u << 31; m[2] = 1u << 1; m[3] = copy; }
    if (move) { m[1] |= 1u << 31; m[2] = 1u << 5; m[3] = move; }
    size_t out = 0x10 + (dom ? 16 : 0);
    uint32_t *o = (uint32_t *)(base + out); o[0] = 0x4f434653; o[1] = ver; o[2] = res; o[3] = 0;
    size_t room = end > out + 16 + 4 ? end - out - 16 - 4 : 0, nout = rnout;
    if (nout > room) nout = room;
    if (nout) memcpy(o + 4, rout, nout);
    size_t after = (nout + 3) / 4;
    if (child) { m[4] = 1; o[4 + after] = child; }
    if (value) o[4] = value;
    return nout;
}
