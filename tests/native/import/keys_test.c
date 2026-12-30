// keys_test: keys a prod.keys does not list but derives from its master keys (GitHub issue #1427), with no game data: the fixture's add-on (nsp_fixture.h) with
// its meta NCA moved to key generation 0c, as a DLC made for a newer firmware is.
//   1 keys with no generation 0c: the probe is refused, and the message names the file and the key
//   2 the same keys with master_key_0c and the sources: the key area key is derived and the add-on reads
//   3 a key the file lists is kept, not derived over
//   4 a title kek derived from master_key_00 and titlekek_source
#define _GNU_SOURCE
#include "nximport.h"
#include "nx_internal.h"
#include "nsp_fixture.h"
#include <unistd.h>

static int fails, checks;
#define CHECK(c, ...) do { checks++; if (!(c)) { fails++; printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
static const uint64_t TID = 0x0100FACE00B0B000ull;

// The meta NCA of the PFS0 at path: its header's key generation set to gen + 1 (the byte at 0x220 counts from 1), encrypted again with the header key
static void meta_to_gen(const char *path, const FxKeys *k, int gen) {
    FILE *f = fopen(path, "r+b"); uint8_t h[0x10]; if (!f || fread(h, 1, 0x10, f) != 0x10) abort();
    uint32_t n, ss; memcpy(&n, h + 4, 4); memcpy(&ss, h + 8, 4);
    uint8_t *tab = malloc(0x18 * n + ss); if (!tab || fread(tab, 1, 0x18 * n + ss, f) != 0x18 * n + ss) abort();
    for (uint32_t i = 0; i < n; i++) {
        uint64_t off; uint32_t no; memcpy(&off, tab + 0x18 * i, 8); memcpy(&no, tab + 0x18 * i + 0x10, 4);
        const char *nm = (const char *)tab + 0x18 * n + no; size_t l = strlen(nm);
        if (l < 9 || strcmp(nm + l - 9, ".cnmt.nca")) continue;
        uint64_t at = 0x10 + 0x18 * n + ss + off; uint8_t hdr[0xC00];
        if (fseek(f, (long)at, SEEK_SET) || fread(hdr, 1, sizeof hdr, f) != sizeof hdr) abort();
        NxAes a1, a2; nx_aes_init(&a1, k->header); nx_aes_init(&a2, k->header + 16);
        nx_aes_xts_decrypt(&a1, &a2, 0, 0x200, hdr, hdr, 0xC00);
        hdr[0x220] = (uint8_t)(gen + 1);
        fx_xts_encrypt(k->header, 0, hdr, 0xC00);
        if (fseek(f, (long)at, SEEK_SET) || fwrite(hdr, 1, sizeof hdr, f) != sizeof hdr) abort();
    }
    free(tab); fclose(f);
}

static void line(FILE *f, const char *name, const uint8_t *p, size_t n) { char x[65]; fx_hex(x, p, n); fprintf(f, "%s = %s\n", name, x); }

int main(void) {
    const char *td = getenv("TMPDIR"); char dir[400], keys[500], old[500], derived[500], listed[500], tk[500]; FxKeys k; FxAddon d;
    snprintf(dir, sizeof dir, "%s/keys_test-XXXXXX", td && *td ? td : "/tmp");
    if (!mkdtemp(dir)) { perror(dir); return 2; }
    snprintf(keys, sizeof keys, "%s/prod.keys", dir); fx_keys_make(&k, keys);
    if (nximport_keys(keys)) { printf("the fixture's keys do not load: %s\n", nximport_last_error()); return 2; }
    fx_addon(&k, dir, "Extra [DLC]", TID, 1, 1, 3, &d);
    meta_to_gen(d.path, &k, 0x0c);

    // sources that derive k.kaek from a made-up master_key_0c, and k.titlekek from master_key_00 (the derivation run backwards with the encrypting halves)
    uint8_t mk0c[16], mk00[16], kek_src[16], kek[16], src_kek[16], area_src[16], key_src[16], tk_src[16]; NxAes a;
    fx_fill(mk0c, 16); fx_fill(mk00, 16); fx_fill(kek_src, 16); fx_fill(src_kek, 16);
    nx_aes_init(&a, mk0c); nx_aes_decrypt_block(&a, kek_src, kek);
    nx_aes_init(&a, kek); nx_aes_encrypt_block(&a, src_kek, area_src);
    nx_aes_init(&a, src_kek); nx_aes_encrypt_block(&a, k.kaek, key_src);
    nx_aes_init(&a, mk00); nx_aes_encrypt_block(&a, k.titlekek, tk_src);
    snprintf(old, sizeof old, "%s/old.keys", dir); snprintf(derived, sizeof derived, "%s/derived.keys", dir);
    snprintf(listed, sizeof listed, "%s/listed.keys", dir); snprintf(tk, sizeof tk, "%s/tk.keys", dir);
    for (int v = 0; v < 4; v++) {
        FILE *f = fopen(v == 0 ? old : v == 1 ? derived : v == 2 ? listed : tk, "w"); if (!f) abort();
        line(f, "header_key", k.header, 32); line(f, "key_area_key_application_00", k.kaek, 16);
        if (v != 3) line(f, "titlekek_00", k.titlekek, 16);
        if (v == 1 || v == 2) { line(f, "master_key_0c", mk0c, 16); line(f, "aes_kek_generation_source", kek_src, 16); line(f, "aes_key_generation_source", key_src, 16);
                                line(f, "key_area_key_application_source", area_src, 16); }
        if (v == 2) line(f, "key_area_key_application_0c", mk00, 16);   // listed, and wrong: kept as it is
        if (v == 3) { line(f, "master_key_00", mk00, 16); line(f, "titlekek_source", tk_src, 16); }
        fclose(f);
    }
    NxImportInfo info[4]; int n = 0;

    CHECK(!nximport_keys(old), "%s", nximport_last_error());
    CHECK(nximport_probe(d.path, info, 4, &n) && strstr(nximport_last_error(), "Extra [DLC].nsp: ") == nximport_last_error()
          && strstr(nximport_last_error(), ".cnmt.nca: prod.keys has no key_area_key_application_0c"), "keys with no generation 0c: refused, the file and the key named (%s)", nximport_last_error());

    CHECK(!nximport_keys(derived), "%s", nximport_last_error());
    n = 0; CHECK(!nximport_probe(d.path, info, 4, &n) && n == 1 && info[0].kind == 2, "master_key_0c and the sources: the key is derived and the add-on reads (%d, %s)", n, nximport_last_error());
    CHECK(nx_keys.has_kaek[0][0x0c] && !memcmp(nx_keys.kaek[0][0x0c], k.kaek, 16), "the derived key is the key area key");
    CHECK(!nx_keys.has_kaek[1][0x0c] && !nx_keys.has_titlekek[0x0c], "no source, no key: ocean has none, nor the title kek of 0c");

    CHECK(!nximport_keys(listed), "%s", nximport_last_error());
    CHECK(!memcmp(nx_keys.kaek[0][0x0c], mk00, 16), "a key the file lists is kept, not derived over");

    CHECK(!nximport_keys(tk), "%s", nximport_last_error());
    CHECK(nx_keys.has_titlekek[0] && !memcmp(nx_keys.titlekek[0], k.titlekek, 16), "titlekek_00 derived from master_key_00 and titlekek_source");

    char cmd[600]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", dir); if (system(cmd)) {}
    printf("keys_test: %d checks, %d failed\n", checks, fails);
    return fails ? 1 : 0;
}
