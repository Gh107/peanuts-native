// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's console languages (language.rs) beside the C they were ported from (old_language.h): every tag made of a set of subtags, random tags, and every
// language against every code, whole, cut short and with one byte changed.
#include "old_language.h"
#include "pn_horizon.h"
#include <stdio.h>

static uint32_t g_seed = 1;
static uint32_t rnd(uint32_t n) {
    g_seed ^= g_seed << 13; g_seed ^= g_seed >> 17; g_seed ^= g_seed << 5;
    return g_seed % n;
}

static long g_tags, g_known, g_pairs, g_equal, g_bad;

static void tag_same(const char *tag) {
    // The old parser scans extension payloads for regions. Give it only the
    // prefix before the first singleton, while Rust gets the complete tag.
    char prefix[32], old[8];
    snprintf(prefix, sizeof prefix, "%s", tag);
    for (char *sep = strpbrk(prefix, "-_"); sep; sep = strpbrk(sep + 1, "-_")) {
        if (strcspn(sep + 1, "-_") == 1) {
            *sep = 0;
            break;
        }
    }
    int known = dm_lang_code(prefix, old), lang = pn_hz_language_of_tag(tag);
    int given = lang < 0 ? PN_LANGUAGE_DEFAULT : lang;
    uint64_t code = pn_hz_language_code(given);
    g_tags++; g_known += known;
    if (known != (lang >= 0) || memcmp(&code, old, 8) || strcmp(pn_hz_language_name(given), old) || old_lang_index(old) != 1 + given
        || old_region(old) != pn_hz_language_region(given)) {
        if (g_bad++ < 10) printf("tag \"%s\": C %d %s, Rust %d %s\n", tag, known, old, lang, pn_hz_language_name(given));
    }
}

static void pair_same(int32_t lang, const char *code) {
    unsigned old = language_code_matches(lang, code), now = pn_hz_language_is(lang, code);
    g_pairs++; g_equal += old;
    if (old != now && g_bad++ < 10) printf("language %d and \"%.8s\": C %u, Rust %u\n", (int)lang, code, old, now);
}

int main(void) {
    static const char *const part[] = {"", "ja", "en", "fr", "de", "it", "es", "nl", "pt", "ru", "ko", "pl", "th", "zh", "sv", "us", "gb", "ca", "ph", "au", "br", "mx",
                                       "419", "tw", "hk", "mo", "cn", "hant", "Hans", "latn", "x", "12345", "EN", "Zh", "TW", "Br", "ES"};
    enum { PARTS = sizeof part / sizeof *part };
    static const char sep[] = "-_";
    char tag[96];
    for (int a = 0; a < PARTS; a++) {
        tag_same(part[a]);
        for (int b = 0; b < PARTS; b++) for (int s = 0; s < 2; s++) {
            snprintf(tag, sizeof tag, "%s%c%s", part[a], sep[s], part[b]); tag_same(tag);
            for (int c = 0; c < PARTS; c++) {
                snprintf(tag, sizeof tag, "%s%c%s-%s", part[a], sep[s], part[b], part[c]); tag_same(tag);
            }
        }
    }
    static const char some[] = "abcdefhijklmnoprstuwzENZHTW-_-_419 .\x80\xff";
    for (int i = 0; i < 2000000; i++) {   // up to 40 characters: past the 31 that count
        size_t n = 0, end = rnd(4) ? rnd(12) : rnd(41);
        if (rnd(3)) n = (size_t)snprintf(tag, sizeof tag, "%s%c", part[rnd(PARTS)], sep[rnd(2)]);
        while (n < end) {
            if (rnd(2)) n += (size_t)snprintf(tag + n, sizeof tag - n, "%s-", part[rnd(PARTS)]);
            else tag[n++] = some[rnd(sizeof some - 1)];
        }
        tag[n] = 0;
        tag_same(tag);
    }
    static const int32_t odd[] = {-1, INT32_MIN, 20, 21, 255, 256, INT32_MAX};
    for (int i = 0; i < 20 + (int)(sizeof odd / sizeof *odd); i++) {
        int32_t lang = i < 20 ? i : odd[i - 20];
        if (old_make(lang) != pn_hz_language_code(lang) && g_bad++ < 10) printf("the code of %d differs\n", (int)lang);
        for (int j = 0; j < 20; j++) for (int cut = 0; cut <= 8; cut++) for (int at = 0; at < 8; at++) for (int with = 0; with < 256; with++) {
            char code[8]; memset(code, cut & 1 ? 0 : 'x', 8);
            size_t n = strlen(k_lang_code[j]) + 1;
            memcpy(code, k_lang_code[j], n < (size_t)cut ? n : (size_t)cut);
            code[at] = (char)with;
            pair_same(lang, code);
        }
    }
    if (PN_LANGUAGES != sizeof k_lang_code / sizeof *k_lang_code) g_bad++;
    printf("%ld tags (%ld known), %ld pairs (%ld equal), %ld different\n", g_tags, g_known, g_pairs, g_equal, g_bad);
    return g_bad != 0;
}
