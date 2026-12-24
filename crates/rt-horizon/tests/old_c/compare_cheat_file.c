// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's reader of cheat files against the C it was (old_cheat_file.h): the same random files, made of whole and damaged parts, with and without a meta file, and the
// same entries, texts, pairs, counts and log lines from each. It also fails when a kind of entry was never made. Built and run by tests/test_cheat_file_old_c.py.
//
// Left out, since the Rust differs on purpose: a meta line over 4,095 bytes is one row and not two, a source without a name is none, and a region of 256 is not region 0.
#ifndef _WIN32
#include <strings.h>
#endif
#include "old_cheat_file.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(a) ((a)[R(sizeof(a) / sizeof *(a))])
static long failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

typedef struct { char s[1 << 18]; size_t n; } text_t;
static text_t txt, meta;
static void put(text_t *t, const char *s) { size_t n = strlen(s); if (t->n + n < sizeof t->s) { memcpy(t->s + t->n, s, n); t->n += n; } }

static const char *const names[] = {"A", "B", "Gold", "Gold", "Y - on", "Y - off", "y: OFF", "Z (on)", "Z (off) ", "Z [ON]", "on", " - on", "W on", "W off", "Moon", "Caf\xc3\xa9",
    "--SectionStart:Items--", "--SectionStart:Items--", "--SectionEnd:Items--", "--SectionStart:--", "--SectionEnd:x-", "--", "a{b", "x[y", "x 20000000[y", "\t t ", "\xff\xfe"};
static const char *const tokens[] = {"20000000", "2000000", "200000000", "dead", "beef", "deadBEEF", "by", "me", "x", "2000000g", "FFF00000", "B0000000", "0400000000004090000001F4", "\f", "]", "}"};
static const char *const programs[] = {"04000000 00004090 000001F4", "04000000 00004090 000001F4", "08100000 00000040 00000001 00000002", "400A0000 00000000 0000002A",
    "14010000 00004000 00000005\n04000000 00004090 00000001\n20000000", "80000040 20000000", "640A0000 00000000 00000009", "72030000 00000004", "C4000000", "04000000 00004090"};
static const char *const blanks[] = {" ", " ", "\t", "  ", "\r", ""};
static const char *const ends[] = {"\n", "\n", "\n", "\r\n", "\n\n", "\v", "", " "};

static void a_name(char *out, size_t n) {
    if (R(12)) { snprintf(out, n, "%s", PICK(names)); return; }
    size_t k = 120 + R(12);   // about as long as fits
    for (size_t i = 0; i < k; i++) out[i] = (char)('a' + i % 26);
    snprintf(out + k, n - k, "%s", R(2) ? "\xc3\xa9\xe2\x82\xac\xf0\x9f\x8d\x8c" : "zz");
}
static void a_txt(void) {
    char name[200];
    int many = R(400) == 0, wide = R(400) == 0;
    for (unsigned k = many ? 330 + R(80) : R(12); k > 0; k--) {
        for (unsigned p = R(8) ? 0 : R(4); p > 0; p--) { put(&txt, PICK(tokens)); put(&txt, PICK(blanks)); }
        a_name(name, sizeof name);
        int m = R(6) == 0;
        if (!R(10)) put(&txt, "20000000");
        put(&txt, PICK(blanks)); put(&txt, m ? "{" : "["); if (R(40)) put(&txt, name); if (R(40)) put(&txt, m ? "}" : "]");
        put(&txt, R(8) ? "\n" : PICK(ends));
        for (unsigned l = R(3); l > 0; l--) {
            if (R(4)) put(&txt, PICK(programs));
            else for (unsigned t = 1 + R(4); t > 0; t--) { put(&txt, PICK(tokens)); put(&txt, PICK(blanks)); }
            put(&txt, R(8) ? "\n" : PICK(ends));
        }
        if (wide && k < 3) { for (unsigned w = 0x1ff0 + R(0x20); w > 0; w--) put(&txt, R(50) ? "20000000" : "20000000 "); put(&txt, "\n20000000 20000000\n"); }
    }
}
static const char *const cols[] = {"name", "kind", "section", "type", "action", "ask", "value_words", "once", "pair", "resolved", "note", "address"};
static const char *const types[] = {"u8", "u16", "u32", "u32", "u64", "s8", "s16", "f32", "f64", "", "u", "u12", "u 32", "u32x", "unsigned32", "3"};
static const char *const asks[] = {"0..9999", "-5..5", "..10", "1..", "..", "", "", "0.5..1.5", "-1e3..1e+20", "0xFF..0x10", "1e..2", "x..y", "5", " 1.. 2", "+.5..-.5", "1...5", "inf..nan"};
static const char *const vwords[] = {"2", "2", "2,5", "2,3", "1", "0,2", "", "2,,3", "-1,2", "99,2", "2 , 2", "x", "2,2,2,2,2,2,2,2,2,2", "99999999999999999999"};
static const char *const addresses[] = {"0:0x40A0", "1:0x40", "2:0x40", "1:64", "0:010", "0:", ":", "", "1", "x:1", "-1:1", "1:0x", "1:-1", "1:0xFFFFFFFFFFFFFFFFF", " 1: 0x7"};
static const char *const kinds[] = {"data", "patch", "patch-off", "patch-off", "unresolved", ""};
static const char *const resolveds[] = {"symbol", "weak", "a weak one", "", ""};
static void a_field(int c) {
    char name[200];
    switch (c) {
        case 0: case 8: if (c && R(2)) break; a_name(name, sizeof name); put(&meta, name); break;
        case 1: put(&meta, PICK(kinds)); break;
        case 2: put(&meta, R(2) ? "" : "Sec"); break;
        case 3: put(&meta, PICK(types)); break;
        case 4: put(&meta, R(2) ? "never-decrease" : "set"); break;
        case 5: put(&meta, PICK(asks)); break;
        case 6: put(&meta, PICK(vwords)); break;
        case 7: put(&meta, R(2) ? "1" : R(2) ? "" : "11"); break;
        case 9: put(&meta, PICK(resolveds)); break;
        case 10: for (unsigned k = R(3) * (R(8) ? 1 : 100); k > 0; k--) put(&meta, "nt "); break;
        case 11: put(&meta, PICK(addresses)); break;
        default: put(&meta, "?"); break;
    }
}
static void a_meta(void) {
    static const char *const heads[] = {"# cheat_anchor.py: compiled from g.toml for build 1\n", "# cheat_anchor.py: compiled from a for build b for build c\n", "# cheat_anchor.py: compiled from x\n",
        "# build 11111111AAAAaaaa 1.2.3\n", "# build 11111111AAAAAAAA 1.0\r\n", "# build 2222222222222222 2\n", "# build 11111111AAAAAAAA\n", "# build 11111111AAAAAAAA \n", "# build 1\n",
        "# build 11111111aaaaaaaa a version too long for its room\n", "#\n"};
    if (R(10)) put(&meta, heads[0]);
    for (unsigned k = R(4); k > 0; k--) put(&meta, PICK(heads));
    if (!R(30)) put(&meta, "\n");
    int order[30], n = 0;
    for (int c = 0; c < 12; c++) if (R(20)) order[n++] = c;
    for (int i = n - 1; i > 0; i--) { int j = (int)R((unsigned)i + 1), t = order[i]; order[i] = order[j]; order[j] = t; }
    if (!R(10)) order[n++] = (int)R(12);   // a column twice
    if (!R(20)) while (n < 27) { order[n] = order[n - 1]; order[n - 1] = 99; n++; }   // more fields than are split
    for (int i = 0; i < n; i++) { if (i) put(&meta, "\t"); put(&meta, order[i] < 12 ? cols[order[i]] : "?"); }
    put(&meta, R(4) ? "\n" : "\r\n");
    for (unsigned rows = R(200) ? R(14) : 200; rows > 0; rows--) {
        if (!R(20)) { put(&meta, PICK(heads)); continue; }
        int upto = R(15) ? n : (int)R((unsigned)n + 1);
        for (int i = 0; i < upto; i++) { if (i) put(&meta, "\t"); a_field(order[i]); }
        put(&meta, rows == 1 && R(2) ? "" : R(6) ? "\n" : "\r\n");
    }
}

static long seen[14];
static const char *const kinds_seen[14] = {"cheat", "master", "broken", "label", "section", "duplicate", "pair", "ask", "never-decrease", "weak", "left out", "glued", "prose", "full"};
static int same_real(double a, double b) { return a == b ? memcmp(&a, &b, sizeof a) == 0 : a != a && b != b; }
static void compare(long run) {
    g_ncheat = g_nskip = g_have_meta = g_junk = g_junk_line = g_glued = 0; g_version[0] = g_meta_src[0] = 0; g_nlog = 0; g_log[0] = 0;
    parse_file("a.txt"); meta_load("a.txt"); pairs_link();
    PnCheatFileInfo info; PnCheatMetaHead h;
    pn_hz_cheat_meta_head(g_meta.s, g_meta.n, g_build, &h);
    PnCheatFile *f = pn_hz_cheat_file_open(txt.s, txt.n, "a.txt", g_meta.s, g_meta.n, g_build, &info);
    static char log[sizeof g_log]; size_t nlog = 0; const char *line;
    for (uint32_t i = 0; (line = pn_hz_cheat_file_log(f, i)); i++) nlog += (size_t)snprintf(log + nlog, sizeof log - nlog, "%s\n", line);
    log[nlog] = 0;
    SAME(!strcmp(log, g_log), "run %ld log\n%.600s---\n%.600s", run, g_log, log);
    SAME(!strcmp(h.source, g_meta_src), "run %ld source \"%s\" \"%s\"", run, g_meta_src, h.source);
    char ver[24]; if (g_meta.s) { meta_version("a.meta.tsv", g_build, ver, sizeof ver); SAME(!strcmp(h.version, ver), "run %ld head version \"%s\" \"%s\"", run, ver, h.version); }
    SAME(!strcmp(info.version, g_version), "run %ld version \"%s\" \"%s\"", run, g_version, info.version);
    SAME((int)info.entries == g_ncheat && (int)info.left_out == g_nskip && (int)info.prose == g_junk && (int)info.prose_line == g_junk_line && (int)info.glued == g_glued,
         "run %ld counts %d %d %d %d %d, %u %u %u %u %u", run, g_ncheat, g_nskip, g_junk, g_junk_line, g_glued, info.entries, info.left_out, info.prose, info.prose_line, info.glued);
    for (int i = 0; i < g_ncheat && i < (int)info.entries; i++) {
        const cheat_t *c = &g_cheat[i]; PnCheatEntry e; pn_hz_cheat_file_entry(f, (uint32_t)i, &e);
        SAME(!strcmp(c->name, e.name) && !strcmp(c->section, e.section) && !strcmp(c->why, e.why) && !strcmp(c->note, e.note) && !strcmp(c->type, e.value_type),
             "run %ld entry %d texts \"%s\" \"%s\" \"%s\", \"%s\" \"%s\" \"%s\"", run, i, c->name, c->section, c->why, e.name, e.section, e.why);
        SAME((uint32_t)c->nins == e.nwords && !memcmp(c->ins, e.nwords ? e.words : c->ins, sizeof(uint32_t) * e.nwords), "run %ld entry %d words %d %u", run, i, c->nins, e.nwords);
        SAME(c->master == e.master && c->on == (e.master && (e.nwords || e.broken)) && c->broken == e.broken && c->label == e.label && c->sec_mark == (uint8_t)e.mark && c->once == e.once && c->weak == e.weak
             && c->pair == e.pair && c->pair_off == e.pair_off && c->dup == (int)e.dup, "run %ld entry %d \"%s\" flags (pair %d %d, off %d %d)", run, i, c->name, c->pair, e.pair, c->pair_off, e.pair_off);
        SAME(c->ask == e.ask && c->has_min == e.has_min && c->has_max == e.has_max && same_real(c->vmin, e.min) && same_real(c->vmax, e.max) && c->nvw == (int)e.nvalue_words,
             "run %ld entry %d ask %d %g %g, %d %g %g", run, i, c->ask, c->vmin, c->vmax, e.ask, e.min, e.max);
        for (int k = 0; k < c->nvw && k < (int)e.nvalue_words; k++) SAME(c->vw[k] == (int)e.value_words[k], "run %ld entry %d value word %d", run, i, k);
        SAME(c->nd == e.never_decrease && (!c->nd || (c->nd_region == e.never_region && c->nd_off == e.never_off)), "run %ld entry %d never-decrease %d %d %llx %llx", run, i, c->nd, e.never_decrease,
             (unsigned long long)c->nd_off, (unsigned long long)e.never_off);
        seen[0]++; seen[1] += c->master; seen[2] += c->broken; seen[3] += c->label; seen[4] += c->section[0] != 0; seen[5] += c->dup > 0; seen[6] += c->pair >= 0; seen[7] += c->ask; seen[8] += c->nd; seen[9] += c->weak;
    }
    for (int i = 0; i < g_nskip && i < (int)info.left_out; i++) {
        PnCheatLeftOut o; pn_hz_cheat_file_left_out(f, (uint32_t)i, &o);
        SAME(!strcmp(o.name, g_skip_name[i]) && !strcmp(o.why, g_skip_why[i]), "run %ld left out %d", run, i);
    }
    seen[10] += g_nskip; seen[11] += g_glued; seen[12] += g_junk; seen[13] += g_ncheat == CHEAT_MAX;
    pn_hz_cheat_file_close(f);
}

int main(void) {
    snprintf(g_build, sizeof g_build, "11111111AAAAAAAA");
    long runs = 60000;
    for (long i = 0; i < runs; i++) {
        txt.n = meta.n = 0;
        a_txt();
        if (R(4)) a_meta();
        if (!R(20)) for (unsigned k = 1 + R(4); k > 0 && txt.n; k--) txt.s[R((unsigned)txt.n)] = (char)(1 + R(127));
        g_txt = (old_file){txt.s, txt.n, 0};
        g_meta = (old_file){meta.n ? meta.s : NULL, meta.n, 0};
        compare(i);
    }
    for (int k = 0; k < 14; k++) if (!seen[k]) { printf("never made: %s\n", kinds_seen[k]); failed++; }
    printf("%ld files, %ld differences;", runs, failed);
    for (int k = 0; k < 14; k++) printf(" %s %ld", kinds_seen[k], seen[k]);
    puts("");
    return failed != 0;
}
