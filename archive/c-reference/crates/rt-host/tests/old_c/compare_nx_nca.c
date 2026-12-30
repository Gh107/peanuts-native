// SPDX-License-Identifier: GPL-3.0-only
// Differential comparison of crates/rt-host/src/nx_nca.rs against the original C helpers in old_nx_nca.h.
// Built and run by tests/test_nx_nca_old_c.py under both -O2 and ASan/UBSan.
#include "old_nx_nca.h"

typedef struct NxKeyScratch { uint8_t mk[32][16], has_mk[32], src[6][16], has_src[6]; } NxKeyScratch;
typedef struct NxFs0Header { uint32_t count, str_size, entry_size; size_t table_size; uint64_t data_off; } NxFs0Header;
typedef struct NxFs0Entry { size_t name_off, name_len; uint64_t off, size; } NxFs0Entry;
typedef struct NxNcaMeta { uint64_t nca_size, title_id; int content_type, key_gen, kaek_idx, has_rights; uint8_t rights_id[16]; } NxNcaMeta;
typedef struct NxSectionHeader { uint64_t ms, me, off, size, data_off; int fs_type, hash_type, crypt_type, has_sparse, has_comp, comp_header_ok; uint8_t ctr[16]; } NxSectionHeader;
typedef struct NxSparseInfo { uint64_t table_off, table_size, phys_base; uint32_t entry_count; uint16_t generation; uint8_t ctr_tmpl[16]; } NxSparseInfo;
typedef struct NxBktrInfo { uint64_t reloc_off, reloc_size, sub_off, sub_size; int base_only; uint32_t ctr_val; } NxBktrInfo;
typedef struct NxCompInfo { uint64_t table_off, table_size, need; uint32_t entry_count, sets; } NxCompInfo;
typedef struct NxRomfsHeader { uint64_t dir_meta_off, dir_meta_size, file_meta_off, file_meta_size, data_base, max_dirs, max_files; } NxRomfsHeader;
typedef struct NxRomfsDirEntry { uint32_t sibling, child, file, name_off, name_len; } NxRomfsDirEntry;
typedef struct NxRomfsFileEntry { uint32_t sibling; uint64_t off, size; uint32_t name_off, name_len; } NxRomfsFileEntry;

int nx_nca_parse_title_key_line(const char *line, NxTitleKey *out);
void nx_nca_parse_prod_key_line(const char *line, NxKeys *nk, NxKeyScratch *sc);
void nx_nca_derive_keys(NxKeys *nk, const NxKeyScratch *sc);
int nx_nca_keys_same(const NxKeys *a, const NxKeys *b);
int nx_nca_parse_fs0_header(const uint8_t h[16], uint64_t base_off, int hfs, uint32_t max_count, uint32_t max_str, NxFs0Header *out);
int nx_nca_parse_fs0_entry(const uint8_t *tab, size_t tab_len, uint32_t count, uint32_t str_size, int hfs, uint32_t idx, uint64_t data_off, NxFs0Entry *out);
int nx_nca_parse_ticket(const uint8_t *buf, size_t len, NxTitleKey *out);
int nx_nca_probe_header_magic(const uint8_t raw[0x400], const uint8_t header_key[32]);
int nx_nca_probe_container(const uint8_t h[0x400], int has_header_key, const uint8_t header_key[32], uint64_t *xci_root_off);
int nx_nca_xci_find_secure(const NxEntry *entries, int n);
void nx_nca_ctr_for(uint8_t ctr[16], const uint8_t tmpl[16], uint64_t abs_off);
const char *nx_nca_leaf_name(const char *path);
int nx_nca_decrypt_header(uint8_t hdr[0xC00], const uint8_t header_key[32]);
void nx_nca_parse_header(const uint8_t hdr[0xC00], NxNcaMeta *out);
int nx_nca_resolve_key(const uint8_t hdr[0xC00], const NxNcaMeta *meta, const NxKeys *keys, int has_tk, const uint8_t tk[16], int personal, uint8_t key_raw[16], NxAes *key_aes, char key_why[160]);
int nx_nca_parse_section(const uint8_t hdr[0xC00], int sec_idx, NxSectionHeader *out);
int nx_nca_parse_sparse_info(const uint8_t fh[0x200], const uint8_t sec_ctr[16], uint64_t nca_size, int key_ready, NxSparseInfo *out);
int nx_nca_parse_bktr_info(const uint8_t fh[0x200], uint64_t sec_size, NxBktrInfo *out);
int nx_nca_parse_comp_info(const uint8_t fh[0x200], NxCompInfo *out);
int nx_nca_node_insert_pos(const NxNode *dir, const char *name);
int nx_nca_parse_romfs_header(const uint8_t h[0x50], uint64_t data_off, NxRomfsHeader *out);
int nx_nca_romfs_dir_entry(const uint8_t *dm, uint64_t dms, uint32_t off, uint64_t *dirs_left, NxRomfsDirEntry *out);
int nx_nca_romfs_file_entry(const uint8_t *fm, uint64_t fms, uint32_t off, uint64_t data_base, uint64_t *files_left, NxRomfsFileEntry *out);
int nx_nca_nacp_first_title(const uint8_t *tb, size_t tb_len, char name[256], char publisher[256]);
int nx_nca_parse_cnmt(const uint8_t *buf, size_t len, int want_program, int *program_max, NxTitle *out);

static uint64_t rng_state = 0x9e3779b97f4a7c15ull;
static uint64_t rnd(void) {
    rng_state ^= rng_state << 13;
    rng_state ^= rng_state >> 7;
    rng_state ^= rng_state << 17;
    return rng_state;
}
static void fill_rand(uint8_t *p, size_t n) {
    for (size_t i = 0; i < n; i++) {
        p[i] = (uint8_t)rnd();
    }
}
static void w16(uint8_t *p, uint16_t v) { p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); }
static void w32(uint8_t *p, uint32_t v) { memcpy(p, &v, 4); }
static void w64(uint8_t *p, uint64_t v) { memcpy(p, &v, 8); }

static long diffs;
#define CHECK(cond, ...) do { if (!(cond)) { if (diffs++ < 20) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } } while (0)

static void xts_encrypt(const uint8_t hk[32], uint64_t sector, uint8_t *p, size_t n) {
    NxAes data, tweak;
    nx_aes_init(&data, hk);
    nx_aes_init(&tweak, hk + 16);
    for (; n; n -= 0x200, sector++) {
        uint8_t t[16] = { 0 };
        for (int i = 0; i < 8; i++) {
            t[15 - i] = (uint8_t)(sector >> (8 * i));
        }
        nx_aes_encrypt_block(&tweak, t, t);
        for (int b = 0; b < 0x20; b++, p += 16) {
            for (int i = 0; i < 16; i++) {
                p[i] ^= t[i];
            }
            nx_aes_encrypt_block(&data, p, p);
            for (int i = 0; i < 16; i++) {
                p[i] ^= t[i];
            }
            int carry = 0;
            for (int i = 0; i < 16; i++) {
                int c = t[i] >> 7;
                t[i] = (uint8_t)((t[i] << 1) | carry);
                carry = c;
            }
            if (carry) {
                t[0] ^= 0x87;
            }
        }
    }
}

static void to_hex_str(char *out, const uint8_t *in, size_t n, int upper) {
    const char *digits = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    for (size_t i = 0; i < n; i++) {
        out[2 * i] = digits[in[i] >> 4];
        out[2 * i + 1] = digits[in[i] & 15];
    }
    out[2 * n] = 0;
}

static void test_hex(void) {
    const char *cases[] = {
        "", "0", "00", "ff", "FF", "aB", "0g", "g0", "00 ", " 00",
        "0123456789abcdefABCDEF0123456789",
        "0123456789abcdefABCDEF0123456789.cnmt.nca",
        "0123456789abcdefABCDEF012345678Z.nca",
        "0123456789abcdef",
    };
    for (size_t i = 0; i < sizeof cases / sizeof *cases; i++) {
        for (size_t n = 0; n <= 16; n++) {
            uint8_t a[16], b[16];
            memset(a, 0xaa, sizeof a);
            memset(b, 0xaa, sizeof b);
            int ra = old_nca_hex(cases[i], a, n);
            int rb = nx_hex(cases[i], b, n);
            CHECK(ra == rb, "hex '%s' n=%zu: old=%d rs=%d", cases[i], n, ra, rb);
            if (!ra) {
                CHECK(!memcmp(a, b, n), "hex bytes '%s' n=%zu", cases[i], n);
            }
        }
        uint8_t pa[16], pb[16];
        memset(pa, 0x55, sizeof pa);
        memset(pb, 0x55, sizeof pb);
        int ra = old_nca_hex_prefix(cases[i], pa);
        int rb = nx_hex_prefix(cases[i], pb);
        CHECK(ra == rb, "hex_prefix '%s': old=%d rs=%d", cases[i], ra, rb);
        if (!ra) {
            CHECK(!memcmp(pa, pb, 16), "hex_prefix bytes '%s'", cases[i]);
        }
    }
    for (int t = 0; t < 200; t++) {
        uint8_t raw[32], a[32], b[32];
        char s[80];
        size_t n = (size_t)(rnd() % 33);
        fill_rand(raw, n);
        to_hex_str(s, raw, n, (int)(rnd() & 1));
        if (rnd() % 4 == 0 && n > 0) {
            s[rnd() % (2 * n)] = 'z';
        }
        int ra = old_nca_hex(s, a, n);
        int rb = nx_hex(s, b, n);
        CHECK(ra == rb && (ra || !memcmp(a, b, n)), "rand hex %d", t);
    }
}

static void test_keys(void) {
    const char *ws_lines[] = {
        "no equals here",
        "   =   ",
        "  \t\v\f00112233445566778899aabbccddeeff = FFEEDDCCBBAA99887766554433221100\r\n",
        "00112233445566778899aabbccddee = 00112233445566778899aabbccddeeff",
        "00112233445566778899aabbccddeeff = 00112233445566778899aabbccddeefg",
    };
    for (size_t i = 0; i < sizeof ws_lines / sizeof *ws_lines; i++) {
        NxTitleKey a, b;
        memset(&a, 0, sizeof a);
        memset(&b, 0, sizeof b);
        int ra = old_nca_parse_title_key_line(ws_lines[i], &a);
        int rb = nx_nca_parse_title_key_line(ws_lines[i], &b);
        CHECK(ra == rb && (!ra || !memcmp(&a, &b, sizeof a)), "title_key_line %zu", i);
    }

    for (int round = 0; round < 60; round++) {
        NxKeys ka, kb;
        NxKeyScratch sb;
        uint8_t mka[32][16], has_mka[32], srca[6][16], has_srca[6];
        memset(&ka, 0, sizeof ka);
        memset(&kb, 0, sizeof kb);
        memset(&sb, 0, sizeof sb);
        memset(mka, 0, sizeof mka);
        memset(has_mka, 0, sizeof has_mka);
        memset(srca, 0, sizeof srca);
        memset(has_srca, 0, sizeof has_srca);

        const char *prefixes[] = {
            "header_key",
            "key_area_key_application_",
            "key_area_key_ocean_",
            "key_area_key_system_",
            "titlekek_",
            "master_key_",
            "key_area_key_application_source",
            "key_area_key_ocean_source",
            "key_area_key_system_source",
            "aes_kek_generation_source",
            "aes_key_generation_source",
            "titlekek_source",
        };
        const char *weird_suf[] = { "00", "0c", "1f", "20", "-1", "+5", " 3", "0z", "zz", "0x" };
        for (int l = 0; l < 40; l++) {
            char line[256];
            char hex[65];
            uint8_t bytes[32];
            int p = (int)(rnd() % 12);
            size_t nb = p == 0 ? 32 : 16;
            fill_rand(bytes, nb);
            to_hex_str(hex, bytes, nb, (int)(rnd() & 1));
            if (rnd() % 12 == 0) {
                hex[0] = 'x';
            }
            if (p >= 1 && p <= 5) {
                const char *suf = rnd() % 5 == 0 ? weird_suf[rnd() % 10] : NULL;
                char sbuf[16];
                if (!suf) {
                    if (snprintf(sbuf, sizeof sbuf, "%02x", (unsigned)(rnd() % 34)) < 0) {
                        abort();
                    }
                    suf = sbuf;
                }
                if (snprintf(line, sizeof line, "  %s%s \t= %s \r\n", prefixes[p], suf, hex) < 0) {
                    abort();
                }
            } else {
                if (snprintf(line, sizeof line, "\t%s = %s\n", prefixes[p], hex) < 0) {
                    abort();
                }
            }
            old_nca_parse_prod_key_line(line, &ka, mka, has_mka, srca, has_srca);
            nx_nca_parse_prod_key_line(line, &kb, &sb);
        }
        old_nca_derive_keys(&ka, mka, has_mka, srca, has_srca);
        nx_nca_derive_keys(&kb, &sb);
        CHECK(old_nca_keys_same(&ka, &kb), "derived keys round %d", round);
        CHECK(nx_nca_keys_same(&ka, &kb) == 1, "keys_same equal round %d", round);

        NxTitleKey t1[2], t2[2];
        fill_rand((uint8_t *)t1, sizeof t1);
        memcpy(t2, t1, sizeof t2);
        ka.tk = t1;
        kb.tk = t2;
        ka.ntk = kb.ntk = 2;
        CHECK(old_nca_keys_same(&ka, &kb) == nx_nca_keys_same(&ka, &kb), "keys_same tk eq");
        t2[1].key[0] ^= 1;
        CHECK(old_nca_keys_same(&ka, &kb) == nx_nca_keys_same(&ka, &kb), "keys_same tk diff");
    }
}

static void test_tickets_and_containers(void) {
    const uint32_t sigs[] = { 0x10000, 0x10001, 0x10002, 0x10003, 0x10004, 0x10005, 0x12345 };
    for (size_t i = 0; i < sizeof sigs / sizeof *sigs; i++) {
        for (int len = 0; len <= 0x400; len += 17) {
            uint8_t buf[0x400];
            fill_rand(buf, (size_t)len);
            if (len >= 4) {
                w32(buf, sigs[i]);
            }
            for (int type = 0; type < 2; type++) {
                if (len >= 0x3b0) {
                    buf[0x240 + 0x141] = (uint8_t)type;
                    buf[0x140 + 0x141] = (uint8_t)type;
                    buf[0x80 + 0x141] = (uint8_t)type;
                    buf[0x60 + 0x141] = (uint8_t)type;
                }
                NxTitleKey a, b;
                memset(&a, 0, sizeof a);
                memset(&b, 0, sizeof b);
                int ra = old_nca_parse_ticket(buf, (size_t)len, &a);
                int rb = nx_nca_parse_ticket(buf, (size_t)len, &b);
                CHECK(ra == rb, "ticket sig=%#x len=%d: old=%d rs=%d", sigs[i], len, ra, rb);
                if (ra == 1) {
                    CHECK(!memcmp(&a, &b, sizeof a), "ticket key sig=%#x len=%d", sigs[i], len);
                }
            }
        }
    }

    // XCI secure partition + nx_container_find
    NxEntry entries[4];
    memset(entries, 0, sizeof entries);
    memcpy(entries[0].name, "update", 6);
    memcpy(entries[1].name, "secure", 6);
    memcpy(entries[2].name, "logo", 4);
    memcpy(entries[3].name, "SECURE", 6);
    CHECK(old_nca_xci_find_secure(entries, 4) == nx_nca_xci_find_secure(entries, 4), "xci secure 1");
    memcpy(entries[3].name, "secure", 6);
    CHECK(old_nca_xci_find_secure(entries, 4) == nx_nca_xci_find_secure(entries, 4), "xci secure 2");
    memcpy(entries[1].name, "normal", 6);
    memcpy(entries[3].name, "logo", 4);
    CHECK(old_nca_xci_find_secure(entries, 4) == nx_nca_xci_find_secure(entries, 4), "xci secure none");

    NxContainer c;
    memset(&c, 0, sizeof c);
    c.e = entries;
    c.n = 4;
    CHECK(old_nca_container_find(&c, "NORMAL") == nx_container_find(&c, "NORMAL"), "container_find hit");
    CHECK(old_nca_container_find(&c, "missing") == nx_container_find(&c, "missing"), "container_find miss");

    // PFS0 / HFS0 header & entry parsing
    for (int hfs = 0; hfs < 2; hfs++) {
        uint8_t h[16] = { 0 };
        memcpy(h, hfs ? "HFS0" : "PFS0", 4);
        w32(h + 4, 2);
        w32(h + 8, 12);
        NxFs0Header fh;
        CHECK(nx_nca_parse_fs0_header(h, 0x200, hfs, 100, 1024, &fh) == 0, "fs0 header ok");
        size_t es = hfs ? 0x40 : 0x18;
        CHECK(fh.table_size == es * 2 + 12 && fh.data_off == 0x200 + 0x10 + es * 2 + 12, "fs0 header math");
        uint8_t tab[0x40 * 2 + 12];
        memset(tab, 0, sizeof tab);
        w64(tab, 0x100);
        w64(tab + 8, 0x200);
        w32(tab + 16, 0);
        w64(tab + es, 0x300);
        w64(tab + es + 8, 0x400);
        w32(tab + es + 16, 4);
        memcpy(tab + es * 2, "abc\0defghijk", 12);
        NxFs0Entry fe;
        CHECK(nx_nca_parse_fs0_entry(tab, fh.table_size, 2, 12, hfs, 0, fh.data_off, &fe) == 0, "fs0 e0");
        CHECK(fe.name_len == 3 && fe.off == fh.data_off + 0x100 && fe.size == 0x200, "fs0 e0 val");
        CHECK(nx_nca_parse_fs0_entry(tab, fh.table_size, 2, 12, hfs, 1, fh.data_off, &fe) == 0, "fs0 e1");
        CHECK(fe.name_len == 8 && fe.off == fh.data_off + 0x300 && fe.size == 0x400, "fs0 e1 non-nul");
        w32(tab + es + 16, 12);
        CHECK(nx_nca_parse_fs0_entry(tab, fh.table_size, 2, 12, hfs, 1, fh.data_off, &fe) == -1, "fs0 e1 oob");
    }

    // Container probe (PFS0, XCI, plaintext NCA, encrypted NCA, missing/wrong key)
    uint8_t ch[0x400];
    uint64_t xci_root = 0;
    uint8_t hk[32];
    fill_rand(hk, 32);
    memset(ch, 0, sizeof ch);
    memcpy(ch, "PFS0", 4);
    CHECK(nx_nca_probe_container(ch, 0, NULL, &xci_root) == 0, "probe PFS0");
    memset(ch, 0, sizeof ch);
    memcpy(ch + 0x100, "HEAD", 4);
    w64(ch + 0x130, 0xF000);
    CHECK(nx_nca_probe_container(ch, 0, NULL, &xci_root) == 1 && xci_root == 0xF000, "probe XCI");
    memset(ch, 0, sizeof ch);
    memcpy(ch + 0x200, "NCA2", 4);
    CHECK(nx_nca_probe_container(ch, 0, NULL, NULL) == 2, "probe plain NCA2");
    xts_encrypt(hk, 0, ch, sizeof ch);
    CHECK(nx_nca_probe_container(ch, 0, NULL, NULL) == -1, "probe enc NCA no key");
    CHECK(nx_nca_probe_container(ch, 1, hk, NULL) == 2, "probe enc NCA right key");
    hk[0] ^= 1;
    CHECK(nx_nca_probe_container(ch, 1, hk, NULL) == -2, "probe enc NCA wrong key");
}

static void test_nca_header_and_keys(void) {
    // ctr_for & leaf_name
    for (int i = 0; i < 100; i++) {
        uint8_t tmpl[16], a[16], b[16];
        fill_rand(tmpl, 16);
        uint64_t off = rnd();
        old_nca_ctr_for(a, tmpl, off);
        nx_nca_ctr_for(b, tmpl, off);
        CHECK(!memcmp(a, b, 16), "ctr_for %d", i);
        // aliasing ctr == tmpl
        memcpy(a, tmpl, 16);
        memcpy(b, tmpl, 16);
        old_nca_ctr_for(a, a, off);
        nx_nca_ctr_for(b, b, off);
        CHECK(!memcmp(a, b, 16), "ctr_for alias %d", i);
    }
    const char *paths[] = { "", "a.nsp", "/a/b/c.nsp", "C:\\x\\y\\z.xci", "/a\\b/c\\d.nca", "trail/" };
    for (size_t i = 0; i < sizeof paths / sizeof *paths; i++) {
        CHECK(old_nca_leaf_name(paths[i]) == nx_nca_leaf_name(paths[i]), "leaf_name %zu", i);
    }

    // NCA header decrypt + key resolve across NCA3, NCA2, bad magic, rights ID, key area, all error paths
    for (int round = 0; round < 120; round++) {
        uint8_t hk[32];
        fill_rand(hk, 32);
        uint8_t hdr_plain[0xC00], ha[0xC00], hb[0xC00];
        fill_rand(hdr_plain, sizeof hdr_plain);
        int kind = round % 3;
        if (kind == 0) {
            memcpy(hdr_plain + 0x200, "NCA3", 4);
        } else if (kind == 1) {
            memcpy(hdr_plain + 0x200, "NCA2", 4);
        } else {
            memcpy(hdr_plain + 0x200, "BAD!", 4);
        }
        hdr_plain[0x206] = (uint8_t)(rnd() % 38);
        hdr_plain[0x220] = (uint8_t)(rnd() % 38);
        hdr_plain[0x207] = (uint8_t)(rnd() % 4);
        if (rnd() & 1) {
            memset(hdr_plain + 0x230, 0, 16);
        }

        memcpy(ha, hdr_plain, sizeof ha);
        xts_encrypt(hk, 0, ha, 0x400);
        if (kind == 0) {
            xts_encrypt(hk, 2, ha + 0x400, 0x800);
        } else if (kind == 1) {
            for (int s = 0; s < 4; s++) {
                xts_encrypt(hk, 0, ha + 0x400 + 0x200 * s, 0x200);
            }
        }
        memcpy(hb, ha, sizeof hb);

        int pa = nx_nca_probe_header_magic(ha, hk);
        CHECK(pa == (kind != 2), "probe_header_magic round %d", round);

        int ra = old_nca_decrypt_header(ha, hk);
        int rb = nx_nca_decrypt_header(hb, hk);
        CHECK(ra == rb, "decrypt_header rc round %d: old=%d rs=%d", round, ra, rb);
        CHECK(!memcmp(ha, hb, sizeof ha), "decrypt_header bytes round %d", round);

        if (ra > 0) {
            NxKeys ks;
            memset(&ks, 0, sizeof ks);
            for (int g = 0; g < 32; g++) {
                ks.has_titlekek[g] = (uint8_t)(rnd() & 1);
                fill_rand(ks.titlekek[g], 16);
                for (int a = 0; a < 3; a++) {
                    ks.has_kaek[a][g] = (uint8_t)(rnd() & 1);
                    fill_rand(ks.kaek[a][g], 16);
                }
            }
            uint8_t tk[16];
            fill_rand(tk, 16);
            int has_tk = (int)(rnd() & 1);
            int personal = (int)(rnd() & 1);

            uint8_t key_a[16] = { 0 }, key_b[16] = { 0 };
            char why_a[160], why_b[160];
            NxNcaMeta meta;
            NxAes aes_b;
            nx_nca_parse_header(hb, &meta);
            int oka = old_nca_resolve_key(ha, &ks, has_tk, tk, personal, key_a, why_a);
            int okb = nx_nca_resolve_key(hb, &meta, &ks, has_tk, tk, personal, key_b, &aes_b, why_b);
            CHECK(oka == okb, "resolve_key ok round %d: old=%d rs=%d", round, oka, okb);
            if (oka) {
                CHECK(!memcmp(key_a, key_b, 16), "resolve_key raw round %d", round);
            } else {
                CHECK(!strcmp(why_a, why_b), "resolve_key why round %d: old='%s' rs='%s'", round, why_a, why_b);
            }
        }
    }
}

static void test_trees_romfs_nacp_cnmt(void) {
    // nx_nca_node_insert_pos & nx_node_find
    char names[6][16] = { "alpha", "beta", "beta2", "gamma", "\x80hi", "\x7flo" };
    NxNode nodes[6], root;
    NxNode *kids[6];
    memset(&root, 0, sizeof root);
    root.name = "";
    root.is_dir = 1;
    root.kids = kids;
    for (int i = 0; i < 6; i++) {
        memset(&nodes[i], 0, sizeof nodes[i]);
        nodes[i].name = names[i];
        int pa = old_nca_node_insert_pos(&root, names[i]);
        int pb = nx_nca_node_insert_pos(&root, names[i]);
        CHECK(pa == pb && pa >= 0, "insert_pos %d: old=%d rs=%d", i, pa, pb);
        memmove(kids + pa + 1, kids + pa, sizeof *kids * (size_t)(root.nkids - pa));
        kids[pa] = &nodes[i];
        root.nkids++;
    }
    CHECK(old_nca_node_insert_pos(&root, "beta") == -1 && nx_nca_node_insert_pos(&root, "beta") == -1, "dup insert");
    NxNode sub;
    memset(&sub, 0, sizeof sub);
    sub.name = "leaf";
    NxNode *subkids[1] = { &sub };
    nodes[1].is_dir = 1;
    nodes[1].kids = subkids;
    nodes[1].nkids = 1;
    const char *qpaths[] = { "alpha", "/beta/leaf", "///beta//leaf", "beta/missing", "missing", "", "/" };
    for (size_t i = 0; i < sizeof qpaths / sizeof *qpaths; i++) {
        CHECK(old_nca_node_find(&root, qpaths[i]) == nx_node_find(&root, qpaths[i]), "node_find '%s'", qpaths[i]);
    }

    // NACP first title
    for (int r = 0; r < 30; r++) {
        uint8_t tb[0x300 * 4];
        memset(tb, 0, sizeof tb);
        int idx = r % 5;
        if (idx < 4) {
            fill_rand(tb + 0x300 * idx, 0x300);
            for (size_t j = 0; j < 0x300; j++) {
                if (tb[0x300 * idx + j] == 0) {
                    tb[0x300 * idx + j] = 'A';
                }
            }
            if (r & 1) {
                tb[0x300 * idx + (r % 250)] = 0;
                tb[0x300 * idx + 0x200 + (r % 200)] = 0;
            }
        }
        char na[256] = "keep", nb[256] = "keep", pa[256] = "pub", pb[256] = "pub";
        int ra = old_nca_nacp_first_title(tb, sizeof tb, na, pa);
        int rb = nx_nca_nacp_first_title(tb, sizeof tb, nb, pb);
        CHECK(ra == rb && !strcmp(na, nb) && !strcmp(pa, pb), "nacp %d", r);
    }

    // CNMT parsing
    for (int r = 0; r < 100; r++) {
        uint8_t buf[0x400];
        size_t len = (size_t)(rnd() % sizeof buf);
        fill_rand(buf, len);
        if (len >= 0x20) {
            const uint8_t types[] = { 0x80, 0x81, 0x82, 0x01 };
            buf[0xC] = types[rnd() % 4];
            w16(buf + 0xE, (uint16_t)(rnd() % 32));
            w16(buf + 0x10, (uint16_t)(rnd() % 12));
            uint16_t ext = old_nca_u16(buf + 0xE);
            uint16_t cc = old_nca_u16(buf + 0x10);
            for (uint32_t k = 0; k < cc; k++) {
                size_t ro = 0x20 + ext + 0x38 * k;
                if (ro + 0x38 <= len) {
                    buf[ro + 0x36] = (uint8_t)(rnd() % 5);
                    buf[ro + 0x37] = (uint8_t)(rnd() % 18);
                }
            }
        }
        int want = (int)(rnd() % 4);
        int pma = (int)(rnd() % 3);
        int pmb = pma;
        NxTitle ta, tb;
        memset(&ta, 0x5a, sizeof ta);
        memset(&tb, 0x5a, sizeof tb);
        int ra = old_nca_parse_cnmt(buf, len, want, &pma, &ta);
        int rb = nx_nca_parse_cnmt(buf, len, want, &pmb, &tb);
        CHECK(ra == rb && pma == pmb, "cnmt rc/pmax %d: old=%d/%d rs=%d/%d", r, ra, pma, rb, pmb);
        if (!ra) {
            CHECK(!memcmp(&ta, &tb, sizeof ta), "cnmt title %d", r);
        }
    }

    // Section, sparse, BKTR, compression, and RomFS header/entry parsing under -O2 & ASan/UBSan
    uint8_t sh_hdr[0xC00];
    memset(sh_hdr, 0, sizeof sh_hdr);
    w32(sh_hdr + 0x240, 6);
    w32(sh_hdr + 0x244, 20);
    sh_hdr[0x402] = NX_FS_PFS0;
    sh_hdr[0x403] = 2;
    sh_hdr[0x404] = 3;
    w64(sh_hdr + 0x440, 0x1000);
    for (int j = 0; j < 8; j++) {
        sh_hdr[0x540 + j] = (uint8_t)(j + 1);
    }
    w32(sh_hdr + 0x250, 20);
    w32(sh_hdr + 0x254, 40);
    sh_hdr[0x602] = NX_FS_ROMFS;
    sh_hdr[0x603] = 3;
    sh_hdr[0x604] = 4;
    w64(sh_hdr + 0x600 + 0x8 + 0x10 + 0x18 * 5, 0x4000);
    memcpy(sh_hdr + 0x600 + 0x188, "BKTR", 4);
    w32(sh_hdr + 0x600 + 0x18C, 1);
    NxSectionHeader sh0, sh1, sh2;
    CHECK(nx_nca_parse_section(sh_hdr, 0, &sh0) == 1 && sh0.off == 6 * 0x200 && sh0.size == 14 * 0x200 && sh0.data_off == 0x1000 && sh0.ctr[0] == 8 && sh0.ctr[7] == 1 && !sh0.has_sparse && !sh0.has_comp, "parse_section 0");
    CHECK(nx_nca_parse_section(sh_hdr, 1, &sh1) == 1 && sh1.fs_type == NX_FS_ROMFS && sh1.data_off == 0x4000 && sh1.has_comp == 1 && sh1.comp_header_ok == 1, "parse_section 1");
    CHECK(nx_nca_parse_section(sh_hdr, 2, &sh2) == 0, "parse_section 2 absent");

    uint8_t fh[0x200];
    memset(fh, 0, sizeof fh);
    uint8_t sctr[16] = { 1, 2, 3, 4, 5, 6, 7, 8, 0 };
    NxSparseInfo si;
    CHECK(nx_nca_parse_sparse_info(fh, sctr, 0x20000, 1, &si) == -1, "sparse bad magic");
    memcpy(fh + 0x158, "BKTR", 4);
    w32(fh + 0x15C, 1);
    w32(fh + 0x160, 2);
    w64(fh + 0x148, 0x1000);
    w64(fh + 0x150, 0x8000);
    w64(fh + 0x168, 0x2000);
    w16(fh + 0x170, 5);
    CHECK(nx_nca_parse_sparse_info(fh, sctr, 0x20000, 0, &si) == -3, "sparse key not ready");
    CHECK(nx_nca_parse_sparse_info(fh, sctr, 0xAFFF, 1, &si) == -2, "sparse oob");
    CHECK(nx_nca_parse_sparse_info(fh, sctr, 0xB000, 1, &si) == 0, "sparse exact fit");
    CHECK(si.generation == 5 && si.ctr_tmpl[5] == 5 && si.ctr_tmpl[6] == 0 && si.ctr_tmpl[7] == 0, "sparse ctr tmpl");

    NxBktrInfo bi;
    CHECK(nx_nca_parse_bktr_info(fh, 0x20000, &bi) == -1, "bktr bad magic");
    memcpy(fh + 0x110, "BKTR", 4);
    memcpy(fh + 0x130, "BKTR", 4);
    w64(fh + 0x100, 0);
    w64(fh + 0x108, 0x4000);
    w64(fh + 0x120, 0x4000);
    w64(fh + 0x128, 0);
    w32(fh + 0x138, 0);
    CHECK(nx_nca_parse_bktr_info(fh, 0x4000, &bi) == 0 && bi.base_only == 1, "bktr base_only");
    w64(fh + 0x128, 0x4000);
    CHECK(nx_nca_parse_bktr_info(fh, 0x7FFF, &bi) == -2, "bktr oob");
    CHECK(nx_nca_parse_bktr_info(fh, 0x8000, &bi) == 0 && bi.base_only == 0, "bktr normal");

    NxCompInfo ci;
    CHECK(nx_nca_parse_comp_info(fh, &ci) == -1, "comp bad magic");
    memcpy(fh + 0x188, "BKTR", 4);
    w32(fh + 0x18C, 1);
    w32(fh + 0x190, 0);
    CHECK(nx_nca_parse_comp_info(fh, &ci) == -2, "comp zero");
    w32(fh + 0x190, 3);
    w64(fh + 0x178, 0x1000);
    w64(fh + 0x180, 0x4000);
    CHECK(nx_nca_parse_comp_info(fh, &ci) == -3, "comp too small");
    w64(fh + 0x180, 0x8000);
    CHECK(nx_nca_parse_comp_info(fh, &ci) == 0 && ci.sets == 1 && ci.need == 0x8000, "comp ok");

    uint8_t rh_raw[0x50];
    memset(rh_raw, 0, sizeof rh_raw);
    NxRomfsHeader rh;
    CHECK(nx_nca_parse_romfs_header(rh_raw, 0x1000, &rh) == -1, "romfs bad hdr");
    w64(rh_raw, 0x50);
    w64(rh_raw + 0x18, 0x60);
    w64(rh_raw + 0x20, 0x40);
    w64(rh_raw + 0x38, 0xA0);
    w64(rh_raw + 0x40, 0x40);
    w64(rh_raw + 0x48, 0x200);
    CHECK(nx_nca_parse_romfs_header(rh_raw, 0x1000, &rh) == 0 && rh.data_base == 0x1200, "romfs hdr ok");
    w64(rh_raw + 0x20, (512ull << 20) + 1);
    CHECK(nx_nca_parse_romfs_header(rh_raw, 0x1000, &rh) == -2, "romfs hdr too big");

    uint8_t dm[0x18 + 0x18 + 3];
    memset(dm, 0, sizeof dm);
    w32(dm + 4, 0xFFFFFFFFu);
    w32(dm + 8, 0x18);
    w32(dm + 12, 0xFFFFFFFFu);
    w32(dm + 0x18 + 4, 0xFFFFFFFFu);
    w32(dm + 0x18 + 8, 0xFFFFFFFFu);
    w32(dm + 0x18 + 12, 0);
    w32(dm + 0x18 + 20, 3);
    memcpy(dm + 0x30, "dir", 3);
    uint8_t fm[0x20 + 4];
    memset(fm, 0, sizeof fm);
    w32(fm + 4, 0xFFFFFFFFu);
    w64(fm + 8, 0x50);
    w64(fm + 16, 0x12);
    w32(fm + 0x1C, 4);
    memcpy(fm + 0x20, "f.bi", 4);
    NxRomfsDirEntry rde;
    NxRomfsFileEntry rfe;
    uint64_t dirs_left = sizeof dm / 0x18;
    uint64_t files_left = sizeof fm / 0x20;
    CHECK(nx_nca_romfs_dir_entry(dm, sizeof dm, 0, NULL, &rde) == 0 && rde.child == 0x18, "romfs root dir");
    CHECK(nx_nca_romfs_dir_entry(dm, sizeof dm, 0x18, &dirs_left, &rde) == 0 && rde.name_len == 3 && !memcmp(dm + rde.name_off, "dir", 3), "romfs child dir");
    CHECK(nx_nca_romfs_file_entry(fm, sizeof fm, 0, 0x1200, &files_left, &rfe) == 0 && rfe.off == 0x1250 && rfe.size == 0x12 && rfe.name_len == 4 && !memcmp(fm + rfe.name_off, "f.bi", 4), "romfs file");
    CHECK(nx_nca_romfs_dir_entry(dm, UINT64_MAX, UINT32_MAX - 4, NULL, &rde) == -1, "romfs dir u32 overflow");
    CHECK(nx_nca_romfs_file_entry(fm, UINT64_MAX, UINT32_MAX - 4, 0, NULL, &rfe) == -1, "romfs file u32 overflow");
    uint64_t zero_left = 0;
    CHECK(nx_nca_romfs_dir_entry(dm, sizeof dm, 0x18, &zero_left, &rde) == -2, "romfs dir budget");
    CHECK(nx_nca_romfs_file_entry(fm, sizeof fm, 0, 0, &zero_left, &rfe) == -2, "romfs file budget");
}

int main(void) {
    test_hex();
    test_keys();
    test_tickets_and_containers();
    test_nca_header_and_keys();
    test_trees_romfs_nacp_cnmt();
    printf("compare_nx_nca: %ld differences\n", diffs);
    return diffs != 0;
}
