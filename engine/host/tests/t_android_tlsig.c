// Host-signalled timelines on the Android replay (crates/rt-vk-backend/src/tlsig.rs): the ring keeps queue order and its bound, and each timeline's host signals
// stay strictly increasing (a value at or below one signalled already, by the ring or by the host's own signal of a failed submission, is skipped)
#include <stdio.h>
#include <string.h>
#include "../../include/pn_vk_backend.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static PnVkbTlsigRing r;
int main(void) {
    int a, b; void *tl = &a, *up = &b; PnVkbTlsigEnt e;
    CHECK(pn_vkb_tlsig_empty(&r) && !pn_vkb_tlsig_pop(&r, &e), "a new ring is empty");
    // queue order across two timelines, with wrap-around
    for (int round = 0; round < 3; round++) {
        for (int i = 0; i < PN_VKB_TLSIG_N; i++) CHECK(pn_vkb_tlsig_push(&r, i & 1 ? up : tl, 1000u * round + i, (void *)(uintptr_t)(i + 1)), "push %d", i);
        CHECK(pn_vkb_tlsig_full(&r) && !pn_vkb_tlsig_push(&r, tl, 1, NULL), "a full ring refuses");
        for (int i = 0; i < PN_VKB_TLSIG_N; i++) { CHECK(pn_vkb_tlsig_pop(&r, &e), "pop %d", i); CHECK(e.v == 1000u * round + i && e.sem == (i & 1 ? up : tl) && e.fence == (void *)(uintptr_t)(i + 1), "order at %d", i); }
        CHECK(pn_vkb_tlsig_empty(&r), "drained");
    }
    // strictly increasing per timeline, timelines independent
    memset(&r, 0, sizeof r);
    CHECK(pn_vkb_tlsig_take(&r, tl, 5), "first value"); CHECK(!pn_vkb_tlsig_take(&r, tl, 5), "the same value again"); CHECK(!pn_vkb_tlsig_take(&r, tl, 4), "a lower value");
    CHECK(pn_vkb_tlsig_take(&r, up, 1), "another timeline's own values"); CHECK(pn_vkb_tlsig_take(&r, tl, 6), "a higher value");
    pn_vkb_tlsig_note(&r, tl, 9);   // the host signalled 9 itself (a failed submission)
    CHECK(!pn_vkb_tlsig_take(&r, tl, 7) && !pn_vkb_tlsig_take(&r, tl, 9), "values covered by the host's own signal are skipped"); CHECK(pn_vkb_tlsig_take(&r, tl, 10), "and later ones signalled");
    if (fails) { printf("t_android_tlsig: %d FAILED\n", fails); return 1; }
    printf("t_android_tlsig: ok\n"); return 0;
}
