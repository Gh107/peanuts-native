// SPDX-License-Identifier: GPL-3.0-only
// engine/peanuts/coop/coop_auth.c as it was in C (pokopia-native's, MIT: engine/peanuts/coop/LICENSE), for compare_coop_auth.c and talk_coop_auth.c. Not
// built into any host. Every name has old_ in front, the random source is an argument and old_link is what conn held of a link's keys.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <string.h>
typedef struct { uint32_t h[8]; uint64_t len; uint8_t buf[64]; size_t n; } old_csha;
typedef struct { old_csha in, out; } old_chmac;   // a key's hashed inner and outer pads
typedef struct { old_chmac ktx, krx, kutx, kurx; int keyed; uint64_t seq_tx, seq_rx, useq_tx, useq_max, uwin; } old_link;
static void old_cwipe(void *p, size_t n);
static void old_put64(uint8_t *p, uint64_t v) { for (int i = 0; i < 8; i++) p[i] = (uint8_t)(v >> 8 * i); }

// ---------- SHA-256 ----------
static const uint32_t K256[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2};
#define ROR(x, n) ((x) >> (n) | (x) << (32 - (n)))
static void sha_block(uint32_t h[8], const uint8_t *p) {
    uint32_t w[64];
    for (int t = 0; t < 16; t++) w[t] = (uint32_t)p[4 * t] << 24 | (uint32_t)p[4 * t + 1] << 16 | (uint32_t)p[4 * t + 2] << 8 | p[4 * t + 3];
    for (int t = 16; t < 64; t++) {
        uint32_t s0 = ROR(w[t - 15], 7) ^ ROR(w[t - 15], 18) ^ w[t - 15] >> 3, s1 = ROR(w[t - 2], 17) ^ ROR(w[t - 2], 19) ^ w[t - 2] >> 10;
        w[t] = w[t - 16] + s0 + w[t - 7] + s1;
    }
    uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], k = h[7];
    for (int t = 0; t < 64; t++) {
        uint32_t t1 = k + (ROR(e, 6) ^ ROR(e, 11) ^ ROR(e, 25)) + ((e & f) ^ (~e & g)) + K256[t] + w[t];
        uint32_t t2 = (ROR(a, 2) ^ ROR(a, 13) ^ ROR(a, 22)) + ((a & b) ^ (a & c) ^ (b & c));
        k = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
    }
    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += k;
}
static void old_csha_init(old_csha *s) {
    static const uint32_t h0[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
    memcpy(s->h, h0, sizeof h0); s->len = 0; s->n = 0;
}
static void old_csha_update(old_csha *s, const void *data, size_t n) {
    const uint8_t *p = data;
    s->len += n;
    if (s->n) {
        size_t k = 64 - s->n < n ? 64 - s->n : n;
        memcpy(s->buf + s->n, p, k); s->n += k; p += k; n -= k;
        if (s->n < 64) return;
        sha_block(s->h, s->buf); s->n = 0;
    }
    for (; n >= 64; p += 64, n -= 64) sha_block(s->h, p);
    if (n) { memcpy(s->buf, p, n); s->n = n; }
}
static void old_csha_final(old_csha *s, uint8_t out[32]) {
    uint64_t bits = s->len * 8;
    uint8_t pad[72] = {0x80};
    size_t padn = (s->n < 56 ? 56 : 120) - s->n;
    for (int i = 0; i < 8; i++) pad[padn + i] = (uint8_t)(bits >> (56 - 8 * i));
    old_csha_update(s, pad, padn + 8);
    for (int i = 0; i < 8; i++) { out[4 * i] = (uint8_t)(s->h[i] >> 24); out[4 * i + 1] = (uint8_t)(s->h[i] >> 16); out[4 * i + 2] = (uint8_t)(s->h[i] >> 8); out[4 * i + 3] = (uint8_t)s->h[i]; }
}
static void old_csha256(const void *p, size_t n, uint8_t out[32]) { old_csha s; old_csha_init(&s); old_csha_update(&s, p, n); old_csha_final(&s, out); }

// ---------- HMAC-SHA256: the key's inner and outer pads are hashed once (old_chmac_key), each message then costs its own blocks plus two ----------
static void old_chmac_key(old_chmac *k, const void *key, size_t n) {
    uint8_t kb[64] = {0}, pad[64];
    if (n > 64) old_csha256(key, n, kb); else if (n) memcpy(kb, key, n);
    for (int i = 0; i < 64; i++) pad[i] = kb[i] ^ 0x36;
    old_csha_init(&k->in); old_csha_update(&k->in, pad, 64);
    for (int i = 0; i < 64; i++) pad[i] = kb[i] ^ 0x5c;
    old_csha_init(&k->out); old_csha_update(&k->out, pad, 64);
    old_cwipe(kb, sizeof kb); old_cwipe(pad, sizeof pad);
}
static void old_chmac_start(const old_chmac *k, old_csha *s) { *s = k->in; }
static void old_chmac_end(const old_chmac *k, old_csha *s, uint8_t out[32]) {
    uint8_t ih[32]; old_csha_final(s, ih);
    old_csha o = k->out; old_csha_update(&o, ih, 32); old_csha_final(&o, out);
}
static void old_chmac_once(const void *key, size_t kn, const void *msg, size_t mn, uint8_t out[32]) {
    old_chmac k; old_csha s; old_chmac_key(&k, key, kn); old_chmac_start(&k, &s); old_csha_update(&s, msg, mn); old_chmac_end(&k, &s, out); old_cwipe(&k, sizeof k);
}

// ---------- HKDF-SHA256 (RFC 5869) ----------
static void old_chkdf_extract(const void *salt, size_t sn, const void *ikm, size_t in, uint8_t prk[32]) {
    static const uint8_t zero[32];
    if (!salt || !sn) { salt = zero; sn = 32; }
    old_chmac_once(salt, sn, ikm, in, prk);
}
static int old_chkdf_expand(const uint8_t prk[32], const void *info, size_t infon, uint8_t *out, size_t outn) {
    if (outn > 255 * 32) return -1;
    old_chmac k; old_chmac_key(&k, prk, 32);
    uint8_t t[32]; size_t tn = 0;
    for (uint8_t i = 1; outn; i++) {
        old_csha s; old_chmac_start(&k, &s);
        old_csha_update(&s, t, tn); if (infon) old_csha_update(&s, info, infon); old_csha_update(&s, &i, 1);
        old_chmac_end(&k, &s, t); tn = 32;
        size_t m = outn < 32 ? outn : 32;
        memcpy(out, t, m); out += m; outn -= m;
    }
    old_cwipe(&k, sizeof k); old_cwipe(t, sizeof t);
    return 0;
}

static int old_cct_eq(const void *a, const void *b, size_t n) {   // constant time in n: no early exit on the first difference
    const volatile uint8_t *x = a, *y = b; uint8_t d = 0;
    for (size_t i = 0; i < n; i++) d |= x[i] ^ y[i];
    return d == 0;
}
static void old_cwipe(void *p, size_t n) { volatile uint8_t *b = p; while (n--) *b++ = 0; }

// ---------- the room code ----------
static const char B32[] = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";   // Crockford's base32
static int old_coop_room_normalize(const char *in, char out[16 + 1]) {
    int k = 0;
    if (!in) return 0;
    for (; *in; in++) {
        char ch = *in;
        if (ch == '-' || ch == ' ') continue;
        if (ch >= 'a' && ch <= 'z') ch = (char)(ch - 'a' + 'A');
        if (ch == 'O') ch = '0';
        else if (ch == 'I' || ch == 'L') ch = '1';   // Crockford's reading of the look-alikes
        if (!strchr(B32, ch) || !ch || k == 16) return 0;
        out[k++] = ch;
    }
    out[k] = 0;
    return k == 16;
}
static void old_coop_room_new(char out[16 + 1], void (*random)(void *, size_t)) {
    uint8_t r[16];
    random(r, sizeof r);
    for (int i = 0; i < 16; i++) out[i] = B32[r[i] & 31];   // 256 is a multiple of 32: no bias
    out[16] = 0;
    old_cwipe(r, sizeof r);
}
static void old_coop_room_format(const char *norm, char out[20]) {
    int k = 0;
    for (int i = 0; i < 16 && norm[i]; i++) { if (i && i % 4 == 0) out[k++] = '-'; out[k++] = norm[i]; }
    out[k] = 0;
}
static void old_croom_keys(const char *norm, uint8_t k_auth[32], uint8_t room_id[16]) {
    static const char salt[] = "pokopia-coop room v1";
    uint8_t prk[32];
    old_chkdf_extract(salt, sizeof salt - 1, norm, strlen(norm), prk);
    old_chkdf_expand(prk, "auth", 4, k_auth, 32);
    old_chkdf_expand(prk, "relay room id", 13, room_id, 16);
    old_cwipe(prk, sizeof prk);
}

// ---------- a link's handshake and keys ----------
// The station proves the code first and the host answers only after checking it, so a stranger who dials a host learns nothing it could guess
// the code from offline. Both proofs bind both nonces; the station's also binds its HELLO (platform and Uid)
static void old_cauth_proof(const uint8_t k_auth[32], int host, const uint8_t ns[16], const uint8_t nh[16], const uint8_t *hello, size_t hn, uint8_t out[32]) {
    static const char ls[] = "PKP3 station proof", lh[] = "PKP3 host proof";
    old_chmac k; old_csha s; old_chmac_key(&k, k_auth, 32); old_chmac_start(&k, &s);
    if (host) old_csha_update(&s, lh, sizeof lh - 1); else old_csha_update(&s, ls, sizeof ls - 1);
    old_csha_update(&s, ns, 16); old_csha_update(&s, nh, 16);
    if (hn) old_csha_update(&s, hello, hn);
    old_chmac_end(&k, &s, out);
    old_cwipe(&k, sizeof k);
}
static void old_cauth_link_keys(old_link *c, const uint8_t k_auth[32], const uint8_t ns[16], const uint8_t nh[16], int host) {
    uint8_t salt[32], prk[32], k[32];
    memcpy(salt, ns, 16); memcpy(salt + 16, nh, 16);
    old_chkdf_extract(salt, 32, k_auth, 32, prk);
    // each direction and each path its own key: a frame cannot be reflected back or replayed as a datagram
    old_chkdf_expand(prk, host ? "tcp h2s" : "tcp s2h", 7, k, 32); old_chmac_key(&c->ktx, k, 32);
    old_chkdf_expand(prk, host ? "tcp s2h" : "tcp h2s", 7, k, 32); old_chmac_key(&c->krx, k, 32);
    old_chkdf_expand(prk, host ? "udp h2s" : "udp s2h", 7, k, 32); old_chmac_key(&c->kutx, k, 32);
    old_chkdf_expand(prk, host ? "udp s2h" : "udp h2s", 7, k, 32); old_chmac_key(&c->kurx, k, 32);
    c->seq_tx = c->seq_rx = 0; c->useq_tx = 0; c->useq_max = 0; c->uwin = 0;
    c->keyed = 1;
    old_cwipe(prk, sizeof prk); old_cwipe(k, sizeof k);
}
// A TCP frame's tag: the first 16 bytes of HMAC(key, seq || length || type || body). seq is each direction's frame count since the keys were made,
// known to both ends and never sent, so a frame dropped, repeated or moved fails the next check
static void old_cauth_frame_tag(const old_chmac *k, uint64_t seq, const uint8_t *hdr5, const uint8_t *body, size_t n, uint8_t tag[16]) {
    uint8_t sq[8], t[32]; old_csha s;
    old_put64(sq, seq);
    old_chmac_start(k, &s); old_csha_update(&s, sq, 8); old_csha_update(&s, hdr5, 5); if (n) old_csha_update(&s, body, n); old_chmac_end(k, &s, t);
    memcpy(tag, t, 16);
}
// A datagram's tag: over its whole header (with its sequence number) and body
static void old_cauth_udp_tag(const old_chmac *k, const uint8_t *pkt, size_t n, uint8_t tag[16]) {
    uint8_t t[32]; old_csha s;
    old_chmac_start(k, &s); old_csha_update(&s, pkt, n); old_chmac_end(k, &s, t);
    memcpy(tag, t, 16);
}
// Datagrams arrive unordered: a 64-packet window below the highest sequence number seen; a number seen before or older than the window is refused
static int old_cauth_replay_ok(uint64_t *max, uint64_t *win, uint64_t seq) {
    if (!seq) return 0;
    if (seq > *max) { uint64_t d = seq - *max; *win = d >= 64 ? 1 : (*win << d) | 1; *max = seq; return 1; }
    uint64_t d = *max - seq;
    if (d >= 64 || (*win >> d & 1)) return 0;
    *win |= 1ull << d;
    return 1;
}
