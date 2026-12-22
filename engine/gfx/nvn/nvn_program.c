// NVN programs: what the game calls. Their keys and the copies binds name: crates/rt-nvn/src/programs.rs
#include "nvn_internal.h"

// ---------- Programs ----------
NVN(nvnProgramInitialize, NVNboolean, NVNprogram *p, NVNdevice *d) {
    (void)d; memset(p, 0, sizeof(prog_t)); ((prog_t *)p)->magic = MAGIC('P', 'R', 'O', 'G'); return 1;
}
NVN(nvnProgramFinalize, void, NVNprogram *p) {
    // the serial goes from the queues' bindings (record copies, nvn_progsnap.h) only when this object owns its keys: a copy's finalize leaves them to the owner
    pthread_mutex_lock(&g_sub_mu); gpb_prog_forget((const prog_t *)p, pn_nvn_prog_owns((const prog_t *)p) ? ((const prog_t *)p)->serial : 0); pthread_mutex_unlock(&g_sub_mu);
    gpb_prog_release((prog_t *)p); ((prog_t *)p)->magic = 0; pn_nvn_prog_drop((const prog_t *)p);
}

// mapped = 1: computed only when the code area is in a registered memory pool (at SetShaders: Mario sets some programs with an unmapped address first and fills it in before the first draw)
static int keys_hash(const PnNvnShaderData *sd, int mapped, uint8_t out[8]) {
    void *mb; uint64_t mo;
    if (!sd->control) return 0;
    uint32_t ncode = pn_nvn_stage_code(sd);
    if (mapped && !(ncode && (gpb_addr(sd->data, ncode, &mb, &mo) || nvn_shader_code_readable(sd->data, ncode)))) return 0;   // (a shader-code pool not placed: guest memory, read here as placed memory is)
    pn_nvn_stage_key(sd, ncode, DM_GAME_SHADER_KEY_SKIP_OFF, DM_GAME_SHADER_KEY_SKIP_LEN, out);
    return 1;
}
// the Android replay notes what a shader's control section says it captures by transform feedback (vka_tf.c), where the shader's key is made: the section
// is only guaranteed valid during SetShaders
void nvn_tf_ctl_note(const uint8_t key[8], const void *control);
int prog_key(const prog_t *p, unsigned st, uint8_t key[8]) {
    if (pn_nvn_prog_key(p, st, key)) return 1;
    if (st >= p->nstage || st >= 6 || !keys_hash(&p->sd[st], 0, key)) return 0;
    nvn_tf_ctl_note(key, p->sd[st].control);
    pn_nvn_prog_key_made(p, st, key);
    return 1;
}
NVN(nvnProgramSetShaders, NVNboolean, NVNprogram *p, int n, const NVNshaderData *sd) {
    prog_t *o = (prog_t *)p;
    if (n < 0 || n > 6) { LOG("[RED] ProgramSetShaders stage count %d", n); return 0; }
    gpb_prog_release(o); pn_nvn_prog_drop(o); o->nstage = n; memcpy(o->sd, sd, n * sizeof *sd); o->serial = nvn_new_serial();   // (the old serial's keys go as the replay's entry does)
    // The keys are computed here (see prog_key in nvn_obj.h): the control section is only guaranteed valid during this call; the code area lives in a memory pool and stays valid while the program is in use
    static int dump = -1; if (dump < 0) dump = pn_env_get("DM_NVN_SHDUMP") != NULL;
    static const char *trace; static int trace_init;
    if (!trace_init) { trace = pn_env_get("DM_NVN_PROGTRACE"); trace_init = 1; }
    uint8_t key[6][8] = {{0}}; uint8_t ok = 0;
    for (int i = 0; i < n; i++) {
        if (keys_hash(&o->sd[i], 1, key[i])) { ok |= (uint8_t)(1u << i); nvn_tf_ctl_note(key[i], sd[i].control); }
        if (trace && (ok & (1u << i))) {
            char hex[17]; for (int j = 0; j < 8; j++) snprintf(hex + j * 2, 3, "%02x", key[i][j]);
            if (strstr(trace, hex)) {
                LOG("[nvn] ProgramSetShaders key=%s control=%p code=%#llx", hex, sd[i].control, (unsigned long long)sd[i].data);
                dm_backtrace((uint64_t)__builtin_frame_address(0));
            }
        }
        if (dump && sd[i].control) { void *c = calloc(1, 0x880); uint32_t nctl, ncode; pn_nvn_ctl_lens(sd[i].control, &nctl, &ncode);
            if (c) { memcpy(c, sd[i].control, nctl == PN_NVN_CTL2_KEY ? 0xd8 : 0x880); o->sd[i].control = c; } }
    }
    pn_nvn_prog_set(o, true, (const uint8_t (*)[8])key, ok);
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
