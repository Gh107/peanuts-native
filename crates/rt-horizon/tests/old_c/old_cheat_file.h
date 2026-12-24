// SPDX-License-Identifier: GPL-3.0-only
// How engine/host/hle_cheats.c read a cheat file and its meta file in C, as it was, with stand-ins for what it used of that file: files in memory, a log kept in a buffer,
// and the verdict of the words, which was rt-horizon's already. compare_cheat_file.c checks crates/rt-horizon/src/cheat_file.rs against it.
#pragma once
#include <ctype.h>
#include <errno.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_horizon.h"
#define CHEAT_MAX 256
#define INS_MAX  0x2000
#define CHEAT_NAME_MAX 128
#define VW_MAX 8
#define SKIP_MAX 64
#define FILE_MAX (4u << 20)

typedef struct {
    char name[CHEAT_NAME_MAX];       // the [Name] / {Name} header line, trimmed
    uint32_t ins[INS_MAX];     // the cheat's code words, one program run per pass
    int nins;
    uint8_t master;            // {Name} header: always on, applied first, not toggleable from the menu
    uint8_t on;                // switched on (masters always; everyone else by the menu's saved <build>.enabled state)
    uint8_t broken;            // unsupported opcode / region / width / condition, or malformed: shown disabled, never runs
    uint8_t dead;              // its program failed at run time (a runaway loop, an else at depth 0, a write into the host's key page):
                               // off until the next reload of the file. A failed memory access never sets it (fails below)
    uint32_t fails;            // accesses that failed since the file was loaded (an unmapped page): ignored like the reference does,
                               // counted into the row's note; the first one logs a [RED] line
    uint8_t pass_fail;         // an access failed in the pass running now (the note stays while the latest pass had one)
    uint8_t noted;             // why holds the failed-access note (cleared, with why, by the first pass without a failure)
    uint64_t note_ns;          // when the note was last rewritten (cheat_fail rewrites it sparingly: the panel reads why unlocked)
    uint8_t label;             // no code words (and no meta action): a credits line or a section marker, never a cheat
    uint8_t sec_mark;          // 1 = [--SectionStart:…--], 2 = [--SectionEnd:…--]
    uint8_t once;              // meta "set": runs one pass, then turns itself off
    uint8_t restore_once;      // the off half of a pair just switched off: runs one pass (the restore), then turns itself off
    uint8_t heap_wait;         // it waited for the game's heap once (logged once)
    int junk_line;             // the first line under it that was not code words (an entry left without code is broken, not a label)
    uint8_t nd;                // meta never-decrease: the host keeps the highest value of (nd_region, nd_off), no program
    uint8_t ask;               // meta "ask": the panel may set the value held in the program words vw[]
    uint8_t weak;              // meta: scripts/cheat_anchor.py resolved one of its anchors weakly
    uint8_t pair_off;          // the off (restore) half of an on / off pair
    int pair;                  // the other half of an on / off pair, -1 none
    int dup;                   // how many earlier entries carry the same name (its <build>.enabled key is "Name #dup+1")
    char why[80];              // the reason text the menu appends to the name: the disabled state (broken, dead) filled at load or
                               // at run time, or, on a running cheat, the failed-access note (" (no effect: N accesses …)")
    char section[CHEAT_NAME_MAX];    // the section it lies in ("" outside any)
    char note[200];            // the meta file's "resolved" and "note", for the panel's tooltip
    char type[8];              // the meta type (u8 … u64, s8 … s64, f32, f64), "" unknown
    char pairname[CHEAT_NAME_MAX];   // the meta pair's name, linked to an index after the meta file is read
    int vw[VW_MAX], nvw;       // the program words holding the value (an 8-byte value: its high word, then its low word)
    double vmin, vmax; uint8_t has_min, has_max;   // the meta ask bounds
    uint8_t nd_region; uint64_t nd_off;            // never-decrease: region 0 main / 1 heap, offset in it
    uint8_t nd_have; uint64_t nd_max;              // never-decrease: the highest value seen since it was turned on
} cheat_t;

static cheat_t g_cheat[CHEAT_MAX]; static int g_ncheat;
static char g_build[17], g_version[24], g_meta_src[256];
static char g_skip_name[SKIP_MAX][CHEAT_NAME_MAX], g_skip_why[SKIP_MAX][160]; static int g_nskip;
static int g_have_meta, g_junk, g_junk_line, g_glued;
static char g_log[1 << 20]; static size_t g_nlog;
static void old_log(const char *fmt, ...) {
    va_list ap; va_start(ap, fmt);
    int n = vsnprintf(g_log + g_nlog, sizeof g_log - g_nlog, fmt, ap);
    va_end(ap);
    if (n > 0 && g_nlog + (size_t)n + 2 < sizeof g_log) { g_nlog += (size_t)n; g_log[g_nlog++] = '\n'; g_log[g_nlog] = 0; }
}
#define LOG old_log

// The two files: "a.txt" and "a.meta.tsv"
typedef struct { const char *s; size_t n, at; } old_file;
static old_file g_txt, g_meta;
static old_file *old_open(const char *path) {
    static old_file opened[4]; static unsigned n;   // meta_load has its file open while meta_source reads it
    old_file *f = &opened[n++ % 4]; *f = strstr(path, ".meta.tsv") ? g_meta : g_txt;
    return f->s ? f : NULL;
}
static size_t old_read(char *to, size_t n, old_file *f) { size_t k = f->n - f->at < n ? f->n - f->at : n; memcpy(to, f->s + f->at, k); f->at += k; return k; }
static char *old_gets(char *to, int cap, old_file *f) {
    int n = 0;
    while (n + 1 < cap && f->at < f->n) { char c = f->s[f->at++]; to[n++] = c; if (c == '\n') break; }
    to[n] = 0;
    return n ? to : NULL;
}
#define FILE old_file
#define fopen(path, mode) old_open(path)
#define fread(to, one, n, f) old_read(to, n, f)
#define fgets old_gets
#define fclose(f) ((void)(f))

static unsigned type_width(const char *t) { int b = atoi(t + (t[0] ? 1 : 0)); return b == 8 || b == 16 || b == 32 || b == 64 ? (unsigned)b / 8 : 0; }
static void cheat_break(cheat_t *c, const PnCheatFault *f) { snprintf(c->why, sizeof c->why, " (%s)", f->why); c->broken = 1; }

// The source a meta file says it was compiled from ("" when none)
static void meta_source(const char *meta_path, char *out, size_t n) {
    out[0] = 0;
    FILE *f = fopen(meta_path, "r");
    if (!f) return;
    char line[512];
    if (fgets(line, sizeof line, f) && !strncmp(line, "# cheat_anchor.py: compiled from ", 33)) {
        char *e = strstr(line, " for build ");
        if (e) snprintf(out, n, "%.*s", (int)(e - line - 33), line + 33);
    }
    fclose(f);
}

// The whole file, with a header glued to a code word ("00000008[Next]": a whole 8-hex-digit word at the start of the line
// or after a space) moved to a piece of its own (a '\v' break, which parse_file splits on without counting a line); NULL
// when it cannot be read or is larger than FILE_MAX (no cheat file is). The caller frees it
static char *read_text(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    char *raw = malloc(FILE_MAX + 2);
    size_t n = raw ? fread(raw, 1, FILE_MAX + 1, f) : 0;
    fclose(f);
    if (!raw) return NULL;
    if (n > FILE_MAX) { LOG("[RED] cheats: %s is larger than %u bytes: not a cheat file", path, FILE_MAX); free(raw); errno = EFBIG; return NULL; }
    raw[n] = 0;
    char *out = malloc(2 * n + 1);
    if (!out) { free(raw); return NULL; }
    size_t o = 0;
    for (size_t i = 0; i < n; i++) {
        if ((raw[i] == '[' || raw[i] == '{') && i >= 8) {   // a header right after a whole code word
            int word = 1;
            for (size_t k = i - 8; k < i && word; k++) word = isxdigit((unsigned char)raw[k]) != 0;
            if (word && (i == 8 || raw[i - 9] == ' ' || raw[i - 9] == '\t' || raw[i - 9] == '\n' || raw[i - 9] == '\r')) { out[o++] = '\v'; g_glued++; }
        }
        out[o++] = raw[i];
    }
    out[o] = 0;
    free(raw);
    return out;
}

// EdiZon's section markers: [--SectionStart:Name--] (1) / [--SectionEnd:Name--] (2), the name copied out; 0 otherwise
static int section_marker(const char *name, char *sec, size_t n) {
    size_t L = strlen(name);
    if (L < 4 || strcmp(name + L - 2, "--")) return 0;
    int kind = !strncmp(name, "--SectionStart:", 15) ? 1 : !strncmp(name, "--SectionEnd:", 13) ? 2 : 0;
    if (!kind) return 0;
    size_t s = kind == 1 ? 15 : 13;
    snprintf(sec, n, "%.*s", (int)(L - 2 - s), name + s);
    return kind;
}

// Parse the file into the cheats array; lines other than [Name] / {Name} headers and 8-hex-digit code words
// separated by spaces are ignored (the brief), with one [RED] line for a line whose words are code-like but not valid.
// An entry without code words is a label (its name only: credits, or a section marker that sets the section of the
// entries after it); every entry notes how many earlier entries carry its name (dup, the key of a duplicate)
static void parse_file(const char *path) {
    char *text = read_text(path);
    if (!text) { LOG("[RED] cheats: cannot read %s (errno %d)", path, errno); return; }
    cheat_t *cur = NULL;
    int lineno = 1, warned = 0;   // the file line of the next piece
    char section[CHEAT_NAME_MAX] = "";
    static uint32_t got[INS_MAX];   // one line's words (static: 32 KB, parse_file runs under g_lock only)
    for (char *line = text, *next; line; line = next) {
        // one piece: a file line, or part of one when a glued header was split off with '\v'
        char *e = line + strcspn(line, "\n\v");
        char sep = *e;
        next = sep ? e + 1 : NULL;
        *e = 0;
        int ln = lineno;            // the file line this piece is on, for the [RED] lines
        if (sep == '\n') lineno++;
        char *p = line;
        while (*p == ' ' || *p == '\t') p++;
        char end = 0;
        if (*p == '[') end = ']';
        else if (*p == '{') end = '}';
        if (end) {   // a header starts a new cheat; the name is what lies inside
            char *q = strchr(p, end);
            size_t nl = q && q > p ? (size_t)(q - p - 1) : 0;
            if (nl == 0 || g_ncheat >= CHEAT_MAX) {
                if (g_ncheat >= CHEAT_MAX && !warned++) LOG("[RED] cheats: more than %d cheats in %s, the rest is skipped", CHEAT_MAX, path);
                cur = NULL;
                continue;
            }
            cur = &g_cheat[g_ncheat++];
            memset(cur, 0, sizeof *cur);
            cur->pair = -1;
            // the name keeps CHEAT_NAME_MAX - 1 characters: a shorter cut once let two long-named cheats share a line in <build>.enabled
            // a cut name ends on a UTF-8 character boundary: the first byte left out must not be a continuation byte
            int keep = (int)(nl > 127 ? 127 : nl);
            if (nl > 127) while (keep > 0 && ((unsigned char)p[1 + keep] & 0xC0) == 0x80) keep--;
            snprintf(cur->name, CHEAT_NAME_MAX, "%.*s", keep, p + 1);
            cur->master = end == '}';
            cur->on = cur->master;
            char sec[CHEAT_NAME_MAX];
            int mark = section_marker(cur->name, sec, sizeof sec);
            if (mark == 1) snprintf(section, sizeof section, "%s", sec);
            if (mark) cur->sec_mark = (uint8_t)mark;
            snprintf(cur->section, CHEAT_NAME_MAX, "%s", mark == 1 ? sec : section);
            if (mark == 2) section[0] = 0;
            for (int i = 0; i < g_ncheat - 1; i++) if (!strcmp(g_cheat[i].name, cur->name)) cur->dup++;
            p = q + 1;                 // dmnt reads on after the header: code words may follow on the same line
            while (*p == ' ' || *p == '\t' || *p == '\r') p++;
            if (!*p) continue;
        }
        if (!cur) continue;   // words before any [Name] / {Name} header belong to nothing: the line is ignored (site files carry prose)
        // The words of the line. dmnt accumulates hex digits and cuts a word every 8, whitespace only separating
        // (peanuts-docs/reference/cheats.md, "The file"), so a token of hex digits whose length is a multiple of 8 is that many
        // words, glued ("0400000000123456"). A token of hex digits of any other length is not code on a Switch either
        // (the file fails there) and here makes the line malformed: a 7-digit word is a typo, never prose. A token with
        // a non-hex character is prose: alone it makes the line one to ignore, beside words it makes the line malformed.
        // Every token is classified before the verdict, so a word after a prose token still counts as a word
        int ngot = 0, prose = 0, oddhex = 0;
        const char *badt = "";   // the token that is not a word, named on the [RED] line
        for (char *s2 = NULL, *t = strtok_r(p, " \t\r", &s2); t; t = strtok_r(NULL, " \t\r", &s2)) {
            size_t L = strlen(t), h = 0;
            while (h < L && isxdigit((unsigned char)t[h])) h++;
            if (h < L) { prose = 1; if (!badt[0]) badt = t; continue; }
            if (L % 8) { oddhex = 1; badt = t; continue; }
            for (size_t k = 0; k < L; k += 8) {
                uint32_t w = 0;
                for (size_t j = k; j < k + 8; j++) {
                    char a = (char)tolower((unsigned char)t[j]);
                    w = w << 4 | (a >= '0' && a <= '9' ? (unsigned)(a - '0') : (unsigned)(a - 'a' + 10));
                }
                if (ngot < INS_MAX) got[ngot++] = w;
                else { LOG("[RED] cheat \"%s\": line %d has more than %d code words, the rest of the line is ignored", cur->name, ln, INS_MAX); break; }
            }
        }
        if (!ngot && !prose && !oddhex) continue;   // only whitespace
        if (prose && !ngot && !oddhex) {   // the file format ignores the line (the brief's "other lines"): prose, once warned
            if (!g_junk++) g_junk_line = ln;
            if (!cur->junk_line) cur->junk_line = ln;
            if (!warned++) LOG("[RED] cheats: %s line %d is not code words and is ignored", path, ln);
            continue;
        }
        if (prose || oddhex) {
            // words would be dropped from a line that held them (or a hex token is not whole words): the dropped token
            // may carry an instruction of its own (a vanished begin or end leaves the body running every frame
            // unconditionally), so the cheat stays off entirely instead of silently running a fragment of itself; once
            // per cheat, with the token named
            if (!cur->broken) {
                cur->broken = 1; snprintf(cur->why, sizeof cur->why, " (malformed line %d)", ln);
                LOG("[RED] cheats: %s: \"%s\" line %d %s \"%s\", the cheat stays off", path, cur->name, ln, oddhex ? "holds hex digits that are not whole words:" : "mixes code words with", badt);
            }
            continue;
        }
        if (cur->nins + ngot > INS_MAX) { LOG("[RED] cheat \"%s\": over %d code words, skipped", cur->name, INS_MAX); continue; }
        memcpy(cur->ins + cur->nins, got, sizeof(uint32_t) * (size_t)ngot);
        cur->nins += ngot;
    }
    free(text);
    // The verdict per cheat: no code words at all is a label (the meta file may still make it a host action), unless lines
// under it were dropped as prose (then it is broken, with the first such line named); anything
    // else is decoded word by word, and one instruction the VM does not run (unsupported opcode, region, width,
    // condition) or the words ending inside a field turns the whole cheat off, shown in the menu with the reason, never run
    for (int i = 0; i < g_ncheat; i++) {
        cheat_t *c = &g_cheat[i];
        if (c->broken) continue;   // already off with its own reason (a malformed line): the decode would overwrite why
        if (c->nins == 0 && c->junk_line) {   // its lines were all prose: a broken cheat (a typo), not a label
            c->broken = 1; snprintf(c->why, sizeof c->why, " (no code words: line %d is not code)", c->junk_line); continue;
        }
        if (c->nins == 0) { c->label = 1; c->on = 0; continue; }
        PnCheatFault f;
        if (!pn_hz_cheat_check(c->ins, (size_t)c->nins, &f)) cheat_break(c, &f);
    }
}

// Split a TSV line into at most max fields in place (empty fields kept); returns the count
static int tsv_split(char *line, char **f, int max) {
    int n = 0;
    char *s = line;
    while (n < max) {
        f[n++] = s;
        char *t = strchr(s, '\t');
        if (!t) break;
        *t = 0; s = t + 1;
    }
    char *e = f[n - 1] + strcspn(f[n - 1], "\r\n"); *e = 0;
    return n;
}

// The display version a meta file's header names for a build ("# build <BID> <version>"), "" when none
static void meta_version(const char *meta_path, const char *bid, char *out, size_t n) {
    out[0] = 0;
    FILE *f = fopen(meta_path, "r");
    if (!f) return;
    char line[512];
    while (fgets(line, sizeof line, f) && line[0] == '#') {
        if (strncmp(line, "# build ", 8) || strncasecmp(line + 8, bid, 16) || line[24] != ' ') continue;
        snprintf(out, n, "%s", line + 25); out[strcspn(out, "\r\n")] = 0;
    }
    fclose(f);
}

// <txt>.meta.tsv: the companion scripts/cheat_anchor.py writes beside a compiled <build>.txt. Its rows go to the
// entries of the same name in file order (a duplicate name's rows to its entries in turn); "unresolved" rows (cheats the
// compiler left out) are listed for the panel. Columns are read by their header names
static void meta_load(const char *txt_path) {
    char path[2100];
    size_t L = strlen(txt_path);
    if (L < 4 || strcasecmp(txt_path + L - 4, ".txt")) return;
    snprintf(path, sizeof path, "%.*s.meta.tsv", (int)(L - 4), txt_path);
    FILE *f = fopen(path, "r");
    if (!f) return;
    g_have_meta = 1;
    meta_source(path, g_meta_src, sizeof g_meta_src);
    enum { NAME, KIND, SECTION, TYPE, ACTION, ASK, VWORDS, ONCE, PAIR, RESOLVED, NOTE, ADDRESS, NCOL };
    static const char *cols[NCOL] = {"name", "kind", "section", "type", "action", "ask", "value_words", "once", "pair", "resolved", "note", "address"};
    int at[NCOL]; for (int k = 0; k < NCOL; k++) at[k] = -1;
    char line[4096]; int cursor = 0, head = 0;
    while (fgets(line, sizeof line, f)) {
        if (line[0] == '#') {
            if (!g_version[0] && !strncmp(line, "# build ", 8) && !strncasecmp(line + 8, g_build, 16) && line[24] == ' ') {
                snprintf(g_version, sizeof g_version, "%s", line + 25); g_version[strcspn(g_version, "\r\n")] = 0;
            }
            continue;
        }
        char *fld[24]; int nf = tsv_split(line, fld, 24);
        if (!head) {   // the header row: column names to indexes
            head = 1;
            for (int i = 0; i < nf; i++) for (int k = 0; k < NCOL; k++) if (!strcmp(fld[i], cols[k])) at[k] = i;
            if (at[NAME] < 0) break;
            continue;
        }
        #define COL(k) (at[k] >= 0 && at[k] < nf ? fld[at[k]] : "")
        const char *name = COL(NAME), *kind = COL(KIND);
        if (!strcmp(kind, "unresolved")) {
            if (g_nskip < SKIP_MAX) { snprintf(g_skip_name[g_nskip], CHEAT_NAME_MAX, "%s", name); snprintf(g_skip_why[g_nskip], 160, "%s", COL(NOTE)); g_nskip++; }
            continue;
        }
        int j = cursor;
        while (j < g_ncheat && strcmp(g_cheat[j].name, name)) j++;
        if (j >= g_ncheat) continue;   // no entry of that name after the previous one: the row is ignored
        cursor = j + 1;
        cheat_t *c = &g_cheat[j];
        if (COL(SECTION)[0] && !c->section[0]) snprintf(c->section, CHEAT_NAME_MAX, "%s", COL(SECTION));
        snprintf(c->type, sizeof c->type, "%s", COL(TYPE));
        if (!strcmp(COL(ONCE), "1")) c->once = 1;
        if (!strcmp(kind, "patch-off")) c->pair_off = 1;
        snprintf(c->pairname, CHEAT_NAME_MAX, "%s", COL(PAIR));
        if (strstr(COL(RESOLVED), "weak")) c->weak = 1;
        snprintf(c->note, sizeof c->note, "%s%s%s", COL(RESOLVED), COL(RESOLVED)[0] && COL(NOTE)[0] ? "; " : "", COL(NOTE));
        if (COL(ASK)[0]) {   // "min..max", either side may be empty
            const char *a = COL(ASK), *dots = strstr(a, "..");
            c->ask = 1;
            if (dots && dots > a) { c->vmin = strtod(a, NULL); c->has_min = 1; }
            if (dots && dots[2]) { c->vmax = strtod(dots + 2, NULL); c->has_max = 1; }
            for (char *s = (char *)COL(VWORDS), *e; *s && c->nvw < VW_MAX; s = *e ? e + 1 : e) {
                long v = strtol(s, &e, 10);
                if (e == s) break;
                if (v >= 0 && v < c->nins) c->vw[c->nvw++] = (int)v;
            }
            // the indexes must be value words of the program's own instructions, in whole values (an 8-byte value is two
            // words): a value set may never rewrite an opcode word behind the load-time verdict
            unsigned w = type_width(c->type);
            if (!w || !c->nvw || c->nvw % (w == 8 ? 2 : 1) || c->broken) c->ask = 0;
            for (int k = 0; k < c->nvw && c->ask; k++) if (!pn_hz_cheat_value_word(c->ins, (size_t)c->nins, (size_t)c->vw[k])) c->ask = 0;
        }
        if (!strcmp(COL(ACTION), "never-decrease") && c->nins == 0) {   // "region:0xOFFSET" of a typed address
            const char *a = COL(ADDRESS), *colon = strchr(a, ':');
            if (colon && type_width(c->type)) {
                c->nd_region = (uint8_t)atoi(a); c->nd_off = strtoull(colon + 1, NULL, 0);
                if (c->nd_region <= 1) { c->nd = 1; c->label = 0; }
            }
        }
        #undef COL
    }
    fclose(f);
}

// "X - on" / "X - off" (also "X on", "X: off", "X (off)", …): the base name and which half, 1 when the name has the form
static int onoff_split(const char *name, char *base, size_t n, int *is_off) {
    size_t e = strlen(name);
    while (e && isspace((unsigned char)name[e - 1])) e--;
    if (e && (name[e - 1] == ')' || name[e - 1] == ']')) e--;
    int off;
    if (e >= 3 && !strncasecmp(name + e - 3, "off", 3)) { off = 1; e -= 3; }
    else if (e >= 2 && !strncasecmp(name + e - 2, "on", 2)) { off = 0; e -= 2; }
    else return 0;
    size_t s = e; int sep = 0;
    while (s && strchr(" -:_([", name[s - 1])) { s--; sep = 1; }
    if (!sep || !s) return 0;
    snprintf(base, n, "%.*s", (int)s, name);
    *is_off = off;
    return 1;
}

// Link on / off pairs: the meta file's pair names first, then the naming convention for files without one; both halves
// must be plain runnable cheats (a master runs whatever its toggle says, so it can never be half of a switch)
static void pairs_link(void) {
    for (int i = 0; i < g_ncheat; i++) {
        cheat_t *c = &g_cheat[i];
        if (!c->pairname[0] || c->pair >= 0 || c->master || c->label || c->nd || c->broken) continue;
        for (int j = 0; j < g_ncheat; j++) {
            cheat_t *o = &g_cheat[j];
            if (j == i || o->pair >= 0 || o->master || o->label || o->nd || o->broken || strcmp(o->name, c->pairname)) continue;
            c->pair = j; o->pair = i; break;
        }
    }
    for (int i = 0; i < g_ncheat; i++) {
        cheat_t *a = &g_cheat[i]; char ba[CHEAT_NAME_MAX]; int offa;
        if (a->pair >= 0 || a->master || a->label || a->nd || !onoff_split(a->name, ba, sizeof ba, &offa)) continue;
        for (int j = i + 1; j < g_ncheat; j++) {
            cheat_t *b = &g_cheat[j]; char bb[CHEAT_NAME_MAX]; int offb;
            if (b->pair >= 0 || b->master || b->label || b->nd || !onoff_split(b->name, bb, sizeof bb, &offb)) continue;
            if (offa == offb || strcasecmp(ba, bb)) continue;
            a->pair = j; b->pair = i; a->pair_off = (uint8_t)offa; b->pair_off = (uint8_t)offb;
            break;
        }
    }
}

#undef FILE
#undef fopen
#undef fread
#undef fgets
#undef fclose
