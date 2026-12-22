// NVN programs: shader keys, the program keys table
#include "nvn_internal.h"

// ---------- Programs ----------
NVN(nvnProgramInitialize, NVNboolean, NVNprogram *p, NVNdevice *d) {
    (void)d; memset(p, 0, sizeof(prog_t)); ((prog_t *)p)->magic = MAGIC('P', 'R', 'O', 'G'); return 1;
}
static void pk_drop(const prog_t *p);   // program keys by serial (below)
static int pk_owned_by(const prog_t *p);
NVN(nvnProgramFinalize, void, NVNprogram *p) {
    // the serial goes from the queues' bindings (record copies, nvn_progsnap.h) only when this object owns its keys: a copy's finalize leaves them to the owner
    pthread_mutex_lock(&g_sub_mu); gpb_prog_forget((const prog_t *)p, pk_owned_by((const prog_t *)p) ? ((const prog_t *)p)->serial : 0); pthread_mutex_unlock(&g_sub_mu);
    gpb_prog_release((prog_t *)p); ((prog_t *)p)->magic = 0; pk_drop((const prog_t *)p);
}
// a program's per-stage keys (side table: the program's serial → host object; bit i of ok = stage i computed). Kept by serial, as the replay keeps the program's resolved
// shaders (vka_shader.c pr_find), not by the NVNprogram's address (crates/rt-nvn prog_keys.rs): keyed by address, a copy of the object had no keys and made them at its first draw
// from the control section, which NVN guarantees only during SetShaders: Ori and the Will of the Wisps (Unity 2018.4) drew with copies whose sections it had reused, and
// 32 vertex shaders got keys no split has. owner: the object SetShaders ran on (pn_nvn_prog_may_drop)
typedef struct { uint8_t key[6][8]; uint8_t ok; const prog_t *owner; const prog_snap_t *snap; } prog_keys_t;
static pthread_mutex_t g_pk_mu = PTHREAD_MUTEX_INITIALIZER; static plat_ptrmap_t *g_pk;   // a dedicated table (keys not shared with other side tables)
static nvn_snap_arena_t g_snap_arena; static const prog_snap_t *g_zero_snap;   // immutable host program snapshots (nvn_progsnap.h)
static const void *pk_id(const prog_t *p) { return pn_nvn_prog_id(p->serial); }
static prog_keys_t *pk_get_locked(const prog_t *p, int make) {
    if (!g_pk && make) g_pk = plat_ptrmap_create();
    prog_keys_t *k = g_pk ? (prog_keys_t *)plat_ptrmap_get(g_pk, pk_id(p)) : NULL;
    if (!k && make) { k = calloc(1, sizeof *k); plat_ptrmap_set(g_pk, pk_id(p), k); }
    return k;
}
// Whether p may drop the keys its serial finds (as pk_drop decides); also when there are none left
static int pk_owned_by(const prog_t *p) {
    pthread_mutex_lock(&g_pk_mu);
    prog_keys_t *k = g_pk ? (prog_keys_t *)plat_ptrmap_get(g_pk, pk_id(p)) : NULL; int r = !k || pn_nvn_prog_may_drop(k->owner, p);
    pthread_mutex_unlock(&g_pk_mu);
    return r;
}
// Resolve or allocate an immutable host snapshot for an initialized program (nvn_progsnap.h); on arena exhaustion, fill key_out/ok_out for inline fallback
const prog_snap_t *pk_bind_snap(const prog_t *g, uint8_t key_out[6][8], uint8_t *ok_out) {
    pthread_mutex_lock(&g_pk_mu);
    const prog_snap_t *snap = NULL;
    if (g->serial) {
        prog_keys_t *k = g_pk ? (prog_keys_t *)plat_ptrmap_get(g_pk, pk_id(g)) : NULL;
        if (k) {
            snap = nvn_prog_snap_cached(&g_snap_arena, &k->snap, g, (const uint8_t (*)[8])k->key, k->ok);
            if (!snap) { memcpy(key_out, k->key, sizeof k->key); *ok_out = k->ok; }
        } else {
            snap = nvn_prog_snap_cached(&g_snap_arena, NULL, g, NULL, 0);
        }
    } else if (!g->nstage) {
        snap = nvn_prog_snap_cached(&g_snap_arena, &g_zero_snap, g, NULL, 0);
    } else {
        snap = nvn_prog_snap_cached(&g_snap_arena, NULL, g, NULL, 0);
    }
    pthread_mutex_unlock(&g_pk_mu);
    return snap;
}
static void pk_drop(const prog_t *p) {
    pthread_mutex_lock(&g_pk_mu);
    prog_keys_t *k = g_pk ? (prog_keys_t *)plat_ptrmap_get(g_pk, pk_id(p)) : NULL;
    if (k && pn_nvn_prog_may_drop(k->owner, p)) { plat_ptrmap_remove(g_pk, pk_id(p)); free(k); }
    pthread_mutex_unlock(&g_pk_mu);
}

// mapped = 1: computed only when the code area is in a registered memory pool (at SetShaders: Mario sets some programs with an unmapped address first and fills it in before the first draw)
// The control section's bytes in the key and the code area's length. NVN: +0x704 is the code area's length; +0x20 holds the section's own length: sections of at least
// 0x880 bytes (all of Mario's, Engage's, Dread's and 13 Sentinels') use the first 0x880; SDK 10's 3D World has 0x850-byte ones followed by other data, so only their own
// length is used (shader_split.py ctl_len). NVN2 (Switch 2, version 0xc9 at +4): the code area's length at +0x44; the key takes the first 0x48 bytes (through the shader's
// own hash at +0x20 and the code lengths), +0x30 hashed as zero: Donkey Kong Bananza's BNSH files hold the section's length there (0xd8, 0xd0 in effects), agl's BAHS 0, also in memory
#define NVN2_KEY_CTL 0x48
static int nvn2_ctl(const uint8_t *c) { uint32_t magic, ver; memcpy(&magic, c, 4); memcpy(&ver, c + 4, 4); return magic == 0x98761234u && ver == 0xc9; }
void nvn_ctl_lens(const void *control, uint32_t *nctl, uint32_t *ncode) {
    const uint8_t *c = control; uint32_t own;
    if (nvn2_ctl(c)) { memcpy(ncode, c + 0x44, 4); *nctl = NVN2_KEY_CTL; return; }
    memcpy(ncode, c + 0x704, 4);
    memcpy(&own, c + 0x20, 4);
    *nctl = own >= 0x760 && own < 0x880 ? own : 0x880;
}
static int keys_hash(const NVNshaderData *sd, int mapped, uint8_t out[8]) {
    uint32_t ncode = 0, nctl; void *mb; uint64_t mo;
    if (!sd->control) return 0;
    nvn_ctl_lens(sd->control, &nctl, &ncode);
    int code = sd->data && ncode && ncode < (1u << 24);
    if (mapped && !(code && (gpb_addr(sd->data, ncode, &mb, &mo) || nvn_shader_code_readable(sd->data, ncode)))) return 0;   // (a shader-code pool not placed: guest memory, read here as placed memory is)
    uint8_t md[32]; plat_sha256_t hc; plat_sha256_init(&hc);
    // Profile key shader_key_skip: bytes of the control section hashed as zeros (shader_split.py key_ctl). Batman: Arkham Knight's engine shares one control section among shaders whose
    // sections differ only in GLSLC's compile information (+0x778..+0x791, +0x7d0..+0x7e7): it hands a program the section of an earlier shader with the same rest, so the bytes there name another shader
    if (nvn2_ctl(sd->control)) {
        uint8_t ctl[NVN2_KEY_CTL]; memcpy(ctl, sd->control, NVN2_KEY_CTL); memset(ctl + 0x30, 0, 4);
        plat_sha256_update(&hc, ctl, NVN2_KEY_CTL);
    } else if (DM_GAME_SHADER_KEY_SKIP_LEN && DM_GAME_SHADER_KEY_SKIP_OFF + DM_GAME_SHADER_KEY_SKIP_LEN <= nctl) {
        uint8_t ctl[0x880]; memcpy(ctl, sd->control, nctl); memset(ctl + DM_GAME_SHADER_KEY_SKIP_OFF, 0, DM_GAME_SHADER_KEY_SKIP_LEN);
        plat_sha256_update(&hc, ctl, nctl);
    } else plat_sha256_update(&hc, sd->control, nctl);
    if (code) plat_sha256_update(&hc, (const void *)(uintptr_t)sd->data, ncode);
    plat_sha256_final(md, &hc); memcpy(out, md, 8);
    return 1;
}
// the Android replay notes what a shader's control section says it captures by transform feedback (vka_tf.c), where the shader's key is made: the section
// is only guaranteed valid during SetShaders
void nvn_tf_ctl_note(const uint8_t key[8], const void *control);
// whether nvnProgramSetShaders made the stage's key (prog_key would otherwise hash the stage's code now, which is not known to be readable or
// written yet at that time: the reason the key is left to the first draw). For the Android replay's program list (vka_shader.c gpb_prog_prefetch)
int prog_key_ready(const prog_t *p, unsigned st) {
    if (st >= p->nstage || st >= 6) return 0;
    pthread_mutex_lock(&g_pk_mu);
    prog_keys_t *k = pk_get_locked(p, 0);
    int r = k && (k->ok >> st & 1);
    pthread_mutex_unlock(&g_pk_mu);
    return r;
}
int prog_key(const prog_t *p, unsigned st, uint8_t key[8]) {
    if (st >= p->nstage || st >= 6) return 0;
    if (nvn_prog_snap_key(p, st, key)) return 1;   // a BindProgram record's snapshot carries the keys SetShaders made
    pthread_mutex_lock(&g_pk_mu);
    prog_keys_t *k = pk_get_locked(p, 0);
    if (k && (k->ok >> st & 1)) { memcpy(key, k->key[st], 8); pthread_mutex_unlock(&g_pk_mu); return 1; }
    pthread_mutex_unlock(&g_pk_mu);
    uint8_t tmp[8];
    if (!keys_hash(&p->sd[st], 0, tmp)) return 0;
    nvn_tf_ctl_note(tmp, p->sd[st].control);
    pthread_mutex_lock(&g_pk_mu);
    k = pk_get_locked(p, 1);
    if (k) { memcpy(k->key[st], tmp, 8); k->ok |= (uint8_t)(1u << st); }
    pthread_mutex_unlock(&g_pk_mu);
    memcpy(key, tmp, 8);
    return 1;
}
// The Android frame replayer (vka_replay.c): a captured program's stage keys (its shader data is not in the capture)
void nvn_prog_keys_set(const prog_t *p, const uint8_t key[6][8], uint8_t ok) {
    pthread_mutex_lock(&g_pk_mu);
    prog_keys_t *k = pk_get_locked(p, 1);
    if (k) { memcpy(k->key, key, sizeof k->key); k->ok = ok; k->snap = NULL; }
    pthread_mutex_unlock(&g_pk_mu);
}
NVN(nvnProgramSetShaders, NVNboolean, NVNprogram *p, int n, const NVNshaderData *sd) {
    prog_t *o = (prog_t *)p;
    if (n < 0 || n > 6) { LOG("[RED] ProgramSetShaders stage count %d", n); return 0; }
    gpb_prog_release(o); pk_drop(o); o->nstage = n; memcpy(o->sd, sd, n * sizeof *sd); o->serial = nvn_new_serial();   // (the old serial's keys go as the replay's entry does)
    // The keys are computed here (see prog_key in nvn_obj.h): the control section is only guaranteed valid during this call; the code area lives in a memory pool and stays valid while the program is in use
    static int dump = -1; if (dump < 0) dump = pn_env_get("DM_NVN_SHDUMP") != NULL;
    static const char *trace; static int trace_init;
    if (!trace_init) { trace = pn_env_get("DM_NVN_PROGTRACE"); trace_init = 1; }
    uint8_t key[6][8] = {{0}}; uint8_t ok = 0;
    for (int i = 0; i < n; i++) {
        if (keys_hash(&sd[i], 1, key[i])) { ok |= (uint8_t)(1u << i); nvn_tf_ctl_note(key[i], sd[i].control); }
        if (trace && (ok & (1u << i))) {
            char hex[17]; for (int j = 0; j < 8; j++) snprintf(hex + j * 2, 3, "%02x", key[i][j]);
            if (strstr(trace, hex)) {
                LOG("[nvn] ProgramSetShaders key=%s control=%p code=%#llx", hex, sd[i].control, (unsigned long long)sd[i].data);
                dm_backtrace((uint64_t)__builtin_frame_address(0));
            }
        }
        if (dump && sd[i].control) { void *c = calloc(1, 0x880); if (c) { memcpy(c, sd[i].control, nvn2_ctl(sd[i].control) ? 0xd8 : 0x880); o->sd[i].control = c; } }
    }
    pthread_mutex_lock(&g_pk_mu);
    prog_keys_t *k = pk_get_locked(o, 1);
    if (k) { memcpy(k->key, key, sizeof k->key); k->ok = ok; k->owner = o; k->snap = NULL; }
    pthread_mutex_unlock(&g_pk_mu);
    OLOG("ProgramSetShaders %p n=%d data0=%#llx", (void *)p, n, n ? (unsigned long long)sd[0].data : 0ull);
    gpb_prog_prefetch(o);   // its libraries load in the background now, not at its first draw
    return 1;
}

// nvnProgramSetShadersExt (NVN 55): each stage is 0x18 bytes = NVNshaderData{data, control} + one 8-byte extension field (filled from SMBW main 0x1074ff0).
// The host identifies stages by the control section and does not use the extension field: convert to plain NVNshaderData and hand it to SetShaders.
typedef struct { NVNbufferAddress data; const void *control; uint64_t ext; } shader_data_ext;
NVN_NOPROTO(nvnProgramSetShadersExt, NVNboolean, NVNprogram *p, int n, const shader_data_ext *sd) {
    if (n < 0 || n > 6) { LOG("[RED] ProgramSetShadersExt stage count %d", n); return 0; }
    NVNshaderData plain[6];
    for (int i = 0; i < n; i++) { plain[i].data = sd[i].data; plain[i].control = sd[i].control; if (sd[i].ext) ONCE_LOG("ProgramSetShadersExt extension field nonzero (%#llx): unused by the host", (unsigned long long)sd[i].ext); }
    return h_nvnProgramSetShaders(p, n, plain);
}

// NVN2 (Switch 2) creates programs from a builder: SetDefaults, SetDevice, SetShaders(count, NVNshaderData[]) and then nvnProgramInitializeFromBuilder (Donkey Kong Bananza). The stages are
// 16-byte {data, control} pairs as in NVN, so initializing from the builder is nvnProgramInitialize + nvnProgramSetShaders. The builder only keeps the caller's array, which the game keeps
// until it initializes the program (its stack frame), as other NVN builders keep their pointers
typedef struct { NVNdevice *dev; const NVNshaderData *sd; int n; } prog_builder_t;
NVN_NOPROTO(nvnProgramBuilderSetDefaults, void, void *b) { memset(b, 0, sizeof(prog_builder_t)); }
NVN_NOPROTO(nvnProgramBuilderSetDevice, void, void *b, NVNdevice *d) { ((prog_builder_t *)b)->dev = d; }
NVN_NOPROTO(nvnProgramBuilderSetShaders, void, void *b, int n, const NVNshaderData *sd) { ((prog_builder_t *)b)->n = n; ((prog_builder_t *)b)->sd = sd; }
NVN_NOPROTO(nvnProgramInitializeFromBuilder, NVNboolean, NVNprogram *p, const void *b) {
    const prog_builder_t *o = (const prog_builder_t *)b;
    return h_nvnProgramInitialize(p, o->dev) && (!o->n || h_nvnProgramSetShaders(p, o->n, o->sd));
}

// nvnProgramSetSampleShading (NVN 53+): whether the program's fragment shader runs once per sample of a multisampled target. Metroid Prime Remastered sets it on its programs
// (modes 0, 1 and 2, from CGraphicsDeviceContext's sample shading state). Metal has no such switch: a fragment function runs per sample when it reads the sample index ([[sample_id]],
// what PIXLD.MYINDEX translates to) or interpolates at a sample, and once per pixel otherwise, so the mode is not applied; on the single-sample targets met so far the two agree
NVN_NOPROTO(nvnProgramSetSampleShading, NVNboolean, NVNprogram *p, int mode) { (void)p; ONCE_LOG("nvnProgramSetSampleShading mode %d: Metal shades per sample only where the shader reads the sample index", mode); return 1; }
