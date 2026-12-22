// NVN host-side object layout and command record format: shared by the nvn_*.c files (interface layer, writes) and the Vulkan replay in engine/gfx/vk_android (reads).
// Objects are stored in place in the NVN object memory allocated by the game, with size not exceeding the reserved size in nvn.h (FITS static assertion).
// State objects (Blend / Color / ... 4–0x18 bytes) are small structs the game copies by value; their layout is packed in place with bit-fields.
#pragma once
#include <stdint.h>
#include <string.h>
#include "nvn.h"
#include "nvn_tex.h"
#include "../../include/pn_nvn_objects.h"   // the objects described in Rust (crates/rt-ir/src/objects.rs)
#include "dmsh_abi.h"   // the shader library ABI shared with the shader build (DMSH_SEPTEX_SLOT0)

#define MAGIC(a, b, c, d) ((uint32_t)(a) | (uint32_t)(b) << 8 | (uint32_t)(c) << 16 | (uint32_t)(d) << 24)
#define FITS(T, H) _Static_assert(sizeof(T) <= sizeof(H), #T " exceeds the reserved size of " #H)

typedef struct { uint32_t flags; } dev_builder_t;                       FITS(dev_builder_t, NVNdeviceBuilder);
typedef struct { uint32_t magic, flags, origin, depth_mode; void *dbg_cb, *dbg_data; } dev_t_;  FITS(dev_t_, NVNdevice);

typedef struct { NVNdevice *dev; uint32_t flags; uint64_t cmd_sz, comp_sz, ctl_sz, flush; void *mem; uint64_t mem_sz; } queue_builder_t;
FITS(queue_builder_t, NVNqueueBuilder);
typedef struct { uint32_t magic; NVNdevice *dev; uint64_t submits; int origin_ll; uint64_t serial; } queue_t;  FITS(queue_t, NVNqueue);

typedef struct { NVNdevice *dev; void *mem; uint64_t size; uint32_t flags; } pool_builder_t;  FITS(pool_builder_t, NVNmemoryPoolBuilder);
// A virtual pool (flags 0x200) keeps its sparse state in vp (nvn_vpool.c struct vpool, NULL for an aliased one); vmode: 0 not mapped yet, 1 aliased onto one physical pool, 2 sparse
typedef struct { uint32_t magic, flags; uint8_t *mem; uint64_t size; struct vpool *vp; int vmode; } pool_t;   FITS(pool_t, NVNmemoryPool);

typedef struct { const pool_t *pool; int64_t off; int32_t n; } dpool_t;                       // Texture / sampler descriptor pool
FITS(dpool_t, NVNtexturePool); FITS(dpool_t, NVNsamplerPool);

typedef struct {
    NVNdevice *dev; nvn_texdesc d; pool_t *pool; int64_t off;
    uint8_t has_layout, layout[8];
    const void *pkg_data;                // TextureBuilderSetPackagedTextureData: copied into the storage at TextureInitialize (13 Sentinels)
    uint8_t set_swz : 1, stencil : 1; uint16_t swz;   // TextureBuilderSetSwizzle: r | g << 3 | b << 6 | a << 9 (NVN's channel enum: 0 zero 1 one 2 R 3 G 4 B 5 A);
                                         // stencil: TextureBuilderSetDepthStencilMode STENCIL (the texture reads the stencil of its depth-stencil storage, as a stencil-mode view does)
    uint32_t gl_name;                    // TextureBuilderSetGLTextureName: the texture is an OpenGL texture's image (nvn_internal.h "GL interop"); 0 = none
} tex_builder_t;                                                                             FITS(tex_builder_t, NVNtextureBuilder);
// Field order packed to 0x80: newer SDKs (SMBW, NVN 55) allocate NVNtexture as 0x80 bytes (allocated from main 0x978c3c, initialized at 0x978cd4);
// the former 0x88 wrote past the object's end and corrupted the adjacent heap block's free list. has_layout sits in the alignment gap after d, layout and serial fill up to 0x80.
typedef struct {
    // set_swz / stencil / swz (as in tex_builder_t) take the alignment gap after d; the size is still 0x80
    uint32_t magic; nvn_texdesc d; uint8_t has_layout, set_swz : 1, stencil : 1; uint16_t swz; nvn_texlayout L; uint8_t *mem; pool_t *pool; int64_t off; uint8_t layout[8];
    uint64_t serial;                     // Initialization serial: the replay layer uses it to find the Vulkan image in the host table (the game may copy the object by value, so object pointers cannot be stored)
} tex_t;                                                                                     FITS(tex_t, NVNtexture);
_Static_assert(sizeof(tex_t) <= 0x80, "tex_t exceeds the newer SDKs' NVNtexture (0x80)");
// The newer SDK's (NVN 55, SMBW) NVNtextureView is only 16 bytes: the game keeps it in a 16-byte stack slot (main +0x5796c), and the former 28-byte record wrote out of bounds over the saved fp / lr,
//   so the function returned to 0x100000000 and crashed. Packed into 16 bytes: levels / layers / format / target + swizzle and depth-stencil mode (the last two only recorded for now)
typedef struct { uint8_t set_levels : 1, set_layers : 1, set_format : 1, set_target : 1, set_swizzle : 1, set_dsmode : 1, dsmode : 2;
                 uint8_t target, base_level, nlevels; uint16_t format, min_layer, nlayers; uint8_t swz[4]; uint16_t _rsv; } view_t;
FITS(view_t, NVNtextureView);
_Static_assert(sizeof(view_t) <= 16, "view_t exceeds the newer SDKs' NVNtextureView (16 bytes)");

// Sampler parameters (one copy shared by builder and object).
// Real NVN puts an 8-byte header at offset 0 of NVNsampler and agl hashes bytes [0x08..0x60) to deduplicate pool slots;
// keeping samp_par at +8 ensures minf/magf/ws/wt are included in the hash while still fitting in NVNsampler's 0x30 bytes on newer SDKs.
typedef struct { uint8_t minf, magf, ws, wt, wr, cmp_mode, cmp_func, reduction; float lod_min, lod_max, lod_bias, aniso, border[4]; } samp_par;   // Enum values are all < 256; reduction takes the padding byte
typedef struct { NVNdevice *dev; samp_par p; } samp_builder_t;                                FITS(samp_builder_t, NVNsamplerBuilder);
typedef struct { uint32_t magic, pad; samp_par p; } samp_t;                                   FITS(samp_t, NVNsampler);   // NVNsampler layout for agl, #521 (0.1.8)

typedef PnNvnProgram prog_t; FITS(prog_t, NVNprogram); FITS(PnNvnShaderData, NVNshaderData);
typedef PnNvnProgramCopy prog_snap_t;   // what a BindProgram record names

typedef struct { uint32_t magic, fenced; uint64_t fence; } sync_t;   /* fenced 2: by WindowAcquireTexture; 3 from a GL fence, fence = the GL layer's handle (nvn_sync.c GL interop) */                           FITS(sync_t, NVNsync);
typedef struct { const pool_t *pool; int64_t off; } ev_builder_t;                             FITS(ev_builder_t, NVNeventBuilder);
typedef struct { uint32_t magic; volatile uint32_t *val; const pool_t *pool; int64_t off; } ev_t; FITS(ev_t, NVNevent);

typedef struct { NVNdevice *dev; void *native; int32_t ntex, interval; NVNtexture *tex[4]; } win_builder_t;
FITS(win_builder_t, NVNwindowBuilder);
// avail[i]: time at which swapchain image i can be acquired again (ns, monotonic clock) = its display time + one present period; pace: target time of this window's present pacer
typedef struct { uint32_t magic; void *native; int32_t ntex, interval, next, crop[4]; NVNtexture *tex[4]; uint64_t presents, avail[4], pace, ticket[4], pfence[4]; int32_t origin_ll; } win_t;   // ticket[i]: ticket of the most recent present of image i; pfence[i]: the last fence reserved when it was presented
FITS(win_t, NVNwindow);   // origin_ll, the device origin when the window was initialized (nvn_present.c nvnWindowInitialize)

// Command buffer: commands are written into the command memory given by the game (AddCommandMemory), handle = segment start address; when it runs out, the game is called back for more memory
typedef struct {
    uint32_t magic, recording;
    uint8_t *cur;                        // Write pointer of the current command memory segment
    uint64_t nvn_flag10;
                                         // +0x10 is left to the game: its inlined NVN header code writes byte 1 here after AddCommandMemory and before BeginRecording / CallCommands (an internal flag of real NVN; main+0x4da5c, main+0xb8dec etc.).
                                         // This used to be the low byte of end: rewritten to 01 it cut the segment end by up to 254 bytes, and SMBW's material setup handles (512-byte blocks at minimum) kept overflowing into host segments at the iPhone's addresses
    uint8_t *end;                        // End of the current command memory segment
    uint8_t *begin;                      // First record of this recording (its handle); recording 2 = not written yet
    PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC cb; void *cb_data;
    NVNdevice *dev;
    uint64_t used;                       // Bytes written since the game last added command memory, across recordings and host segments, including segment-switch JUMPs (returned by GetCommandMemoryUsed)
    int32_t tex_base, samp_base;         // Host-table bases of the texture / sampler pool this command buffer last bound (nvn_dpool.c dpool_add; 0 = the first pool of its kind)
    size_t ctl_size;                     // Bytes in the last control memory block supplied by the game (the host records no control commands)
    int64_t copy_row, copy_img;          // the last SetCopyRowStride / SetCopyImageStride recorded (0: none, tightly packed), for the bytes a buffer ↔ texture copy names (nvn_record.c copy_span)
    uint64_t mem_size;                   // GetCommandMemorySize: used + free as of the last segment switch (AddCommandMemory, a host-lent segment, a lent room's tail given back), then fixed until the next one, as on NVN.
                                         // One aligned store per switch: a thread reading it while another records into the buffer sees a steady value (hle_nvn.c, at GetCommandMemorySize)
    uint8_t cb_disabled;                 // SetCommandMemoryCallbackEnabled(false): 1 = do not invoke cb on out-of-command-memory; reset to 0 on Initialize
} cmd_t;                                                                                   FITS(cmd_t, NVNcommandBuffer);

// ---------- State objects (defaults follow the NVN / GL defaults) ----------
typedef struct { uint32_t blend_en : 8, logic_op : 4, alpha_func : 4; } color_st;            FITS(color_st, NVNcolorState);
typedef struct { uint32_t mask; } chmask_st;            /* 4 bits per target: r=1 g=2 b=4 a=8, bit set = write */ FITS(chmask_st, NVNchannelMaskState);
// adv: NVN advanced blend mode (0 = none); adv_npm: the source is not premultiplied (SetAdvancedPremultipliedSrc(false)); adv_ovl: overlap mode (0 = uncorrelated, the default)
typedef struct { uint64_t target : 3, src_rgb : 7, dst_rgb : 7, src_a : 7, dst_a : 7, eq_rgb : 3, eq_a : 3, adv : 6, adv_npm : 1, adv_ovl : 2; } blend_st;
FITS(blend_st, NVNblendState);
typedef struct { uint8_t enable, samples, a2c, a2c_dither, raster_samples, cov_mod, cov2color_en, cov2color_out, sl_en, sl_grid; } ms_st;
FITS(ms_st, NVNmultisampleState);
typedef struct { uint32_t cull : 2, front : 1, mode : 2, offset_en : 3; } poly_st;           FITS(poly_st, NVNpolygonState);
typedef struct {
    uint64_t dt : 1, dw : 1, df : 4, st : 1, sf_f : 4, sf_b : 4,
             fail_f : 4, zfail_f : 4, zpass_f : 4, fail_b : 4, zfail_b : 4, zpass_b : 4;
} ds_st;                                                                                     FITS(ds_st, NVNdepthStencilState);
typedef struct { uint32_t fmt : 8, offset : 19, stream : 5; } va_st;                         FITS(va_st, NVNvertexAttribState);
typedef struct { uint32_t stride, divisor; } vs_st;                                          FITS(vs_st, NVNvertexStreamState);

// ---------- Command records: {op, size (including header, aligned to 8)} + payload ----------
typedef struct { uint32_t op, size; } op_hdr;
// The op numbers and payload structs are generated from ir/ops.toml (crates/nvn-ir-gen): edit the schema, not the generated header
#include "ir/nvn_ir_gen.h"
static inline const p_bind_vbuf *vbuf_rec(uint32_t op, const void *a, p_bind_vbuf *t) {
    if (op != OP_BIND_VBUF1) return a;
    const p_bind_vbuf1 *b = a;
    t->first = (int32_t)b->index; t->n = 1; t->r[0] = (NVNbufferRange){b->addr, b->size}; return t;
}
static inline const p_bind_buf *bind_buf_rec(uint32_t op, const void *a, p_bind_buf *t) {
    if (op != OP_BIND_UBO_SMALL) return a;
    const p_bind_ubo_small *b = a;
    *t = (p_bind_buf){b->stage, b->index, b->addr, b->size}; return t;
}
#define BIND_TEX1_NOBASE 0x100
static inline const p_bind_handles *bind_rec(uint32_t op, const void *a, p_bind_handles *t) {
    if (op != OP_BIND_TEX1) return a;
    const p_bind_tex1 *b = a; uint64_t tid = b->h & 0xfffff, sid = (uint32_t)b->h >> 20;
    int nobase = b->stage & BIND_TEX1_NOBASE; int32_t tb = nobase ? 0 : b->tbase, sb = nobase ? 0 : b->sbase;
    t->stage = b->stage & ~BIND_TEX1_NOBASE; t->first = b->slot; t->n = 1; t->defer = 0; t->src = 0;
    t->h[0] = (tid ? tid + (uint64_t)tb : 0) | (sid ? sid + (uint64_t)sb : 0) << 20; return t;
}
// Texture slots of a stage: 0-127 nvnCommandBufferBindTexture's (combined handles), 128-255 the separate texture binds. The driver keeps the two in tables of their own (c2 DMSH_C2_TEX + 8 r and
// DMSH_C2_SEPTEX + 8 r, dmsh_abi.h), which the shaders' reflection names as these slots, so a game may bind both kinds in the same frame (Monster Hunter Rise: BindTexture slot 0 beside separate slots 0-4)
#define NVN_SEPTEX_SLOT0 DMSH_SEPTEX_SLOT0
// p_draw.prim of an NVN2 nvnCommandBufferDrawMeshTasks (first, count: task workgroups, or mesh workgroups for a program without a task shader): outside NVN's primitives.
// Recorded on Android only, where the Vulkan replay draws it through a mesh pipeline (vka_draw.c) (after switch2mac, MIT)
#define NVN_PRIM_MESH 0x100
// A draw record stops before ind unless it is an indirect draw or a multi-draw (hle_nvn.c rec_draw); read it with draw_rec / draw_idx_rec, which give the missing fields as 0.
// Games size command memory by what nvnCommandBufferGetCommandMemoryUsed reports, so a plain draw must not take more of it than the real driver's commands do. Breath of the Wild
// records each mesh's draw into a scratch command buffer and reserves that many bytes per mesh for the model's prerecorded draws, in the heap its resource size table sizes:
// at 0x50 bytes per recorded draw (0x30 now, with its END) three models needed one 4 KB page more than their table entry, and loading them crashed (main+0x155a7a4)
static inline const p_draw *draw_rec(const void *a, uint32_t size, p_draw *t) { if (size - 8 >= sizeof *t) return a; memset(t, 0, sizeof *t); memcpy(t, a, size - 8); return t; }
static inline const p_draw_idx *draw_idx_rec(const void *a, uint32_t size, p_draw_idx *t) { if (size - 8 >= sizeof *t) return a; memset(t, 0, sizeof *t); memcpy(t, a, size - 8); return t; }
// A host-only bit in flags: DM_COPY_RESOLVE = this is a Downsample (multisample resolve), recorded as a texture copy so everything else treats it as one (reads the source, writes the destination)
#define DM_COPY_RESOLVE 0x40000000
// FSR 3.1's inputs for one DLSS evaluation (vka_exec.c dlss_eval, mode 4 -> vka_fsr3.c): the colour and output rectangles as a copy's, then depth, motion vectors, jitter, their scale, the reset
typedef struct { p_copy_t2t c; const tex_t *depth, *motion; float jitter[2], mv[2]; uint32_t reset; } p_dlss_t2t;

// Entry point of the replay layer (vka_worker.c): replays a set of command handles into the current submission
void gpb_exec(const uint8_t *handle);
void gpb_exec_rest(const uint64_t *handles, int n);   // Tells which handles in this submission still follow the current handle (used by the pass lookahead across handles)
// Present: draw the game's window texture to the Android window's swapchain (vka_present.c; only counts when there is no window)
uint64_t gpb_present(const tex_t *t, double period_s, const int crop[4]);   // Enqueue a present and return the ticket immediately; period_s: minimum time this image is displayed (= present period, 0 = unlimited)
void gpb_present_wait(uint64_t ticket);                    // Wait until the present with this ticket has been processed (handed to the present thread's GPU queue)
void gpb_present_flush(void);                              // Wait until all enqueued presents have been processed
int gpb_display_hz(void);                                   // Maximum refresh rate of the screen (Hz) when there is a window, 0 without a window
void gpb_set_tex_pool_n(int n);                            // Texture descriptor pool capacity: texture IDs outside the pool are treated as 'empty slots' (read 0)
// Timing instrumentation: submissions are tagged with the frame number; GPU time = the busy time between the timestamps of all of that frame's submissions (vka_exec.c gpu_slot_done), readable only after all complete (otherwise −1)
void gpb_set_frame(uint64_t f);
double gpb_gpu_ms(uint64_t f);
void gpb_sub_index(const uint64_t *h, int n);   // Start of submission: build the store lookahead index in replay order (a no-op in the Vulkan replay)
void xv_test_counts(int *dc, int *viol);
void gpb_stats(uint64_t *passes, uint64_t *draws);
uint64_t gpb_drawable_ns_take(void);   // Take and zero: cumulative ns spent waiting for vkAcquireNextImageKHR in present
int gpb_has_window(void);
int gpb_fps_target(void);                                   // target frame rate 30 / 60 (power-saving mode, DM_FPS, the game itself asking for 30)
double gpb_presented_time(uint64_t n);
   // Actual presentation time (seconds) of the n-th present (counted from 1); 0 = not ready, −1 = dropped
// Texture release (at Finalize)
void gpb_tex_init(const tex_t *t);      // TextureInitialize: the serial belongs to a live texture object until gpb_tex_release
void gpb_tex_release(tex_t *t);
void gpb_pkg_stats(uint64_t *uploads, uint64_t *reuploads);
unsigned gpb_cpu_tex_count(void);   // live textures the CPU writes (retired snapshots are excluded)
uint64_t gpb_upload_ns_take(void);   // Take and zero: time spent uploading packaged textures on the submit thread since last time   // DM_NVN_DIRTYCHECK diagnostic: number of missed detections   // Packaged textures: number of first uploads, number of re-uploads due to pool content changes
void gpb_create_stats(uint64_t *lib, uint64_t *pso);   // Cumulative: number of shader libraries loaded synchronously on the submit thread, number of render + compute pipelines created synchronously (those taken from warm-up do not count)
// CPU texture read: starting at level / layer0, written into dst with row / img byte strides
void gpb_read_texels(const tex_t *t, unsigned level, unsigned layer0, const NVNcopyRegion *r, uint8_t *dst, size_t row, size_t img);
// Descriptor pool registration (texture ID / sampler ID → object snapshot), program release
void gpb_reg_tex(int id, const tex_t *t, const view_t *v);
void gpb_reg_image(int id, const tex_t *t, const view_t *v);   // RegisterImage declares image use even when the builder omitted IMAGE
// textures written by WriteTexels (recorded by serial): the replay layer treats them like packaged textures, uploaded from guest memory and re-uploaded on dirty pages
void gpb_tex_cpu_written(const tex_t *t);
void gpb_tex_write_region(const tex_t *t, unsigned level, unsigned layer0, const NVNcopyRegion *r, const uint8_t *src, size_t row, size_t img);
// nvn_texture.c: a texture tex_flush_upload / tex_dirty_upload registered and has not resolved yet; GPU copies written into the destination texture's storage as well (see there)
int nvn_ft_tracked(uint64_t serial);
// Texture follow (Android vka_texfollow.h, DM_VK_TEX_FOLLOW; vka_tex.c): its mode (0 off, 1 on with profile keys in force, 2 on and
// keys ignored); a flush over a registered texture when tex_flush_upload is not in force; flush registry counts; the rule's cumulative decisions (NVN_TF_N, VKA_TF_*)
enum { NVN_TF_N = 9 };
int nvn_tex_follow(void);
void gpb_tex_flushed(const tex_t *t);
void nvn_ft_stats(uint64_t *registered, uint64_t *marks);
void nvn_tex_follow_counts(uint64_t *c);
void vka_tex_follow_line(unsigned long long frame);
void vka_swbcn_line(unsigned long long frame);   // software-decoded BCn copies and block-linear write-backs per summary window (Android vka_exec.c)
int nvn_tex_mirror_b2t(const tex_t *t, unsigned level, unsigned layer0, const NVNcopyRegion *r, const uint8_t *src, size_t row, size_t img);
int nvn_tex_mirror_t2t(const tex_t *s, unsigned sl, unsigned ss, const NVNcopyRegion *sr, const tex_t *d, unsigned dl, unsigned ds, const NVNcopyRegion *dr);
// A program's per-stage shader key (nvn_program.c): the first 8 bytes of sha256(first 0x880 bytes of the control section (its own length when shorter) + code area). Computed at SetShaders (NVN lets the caller free the control section once it returns, and Unity does);
// a stage whose code area was not yet in any memory pool then is computed the first time it is asked for. Returns 0 = no such stage. The keys: crates/rt-nvn/src/programs.rs
int prog_key(const prog_t *p, unsigned stage, uint8_t key[8]);
void gpb_reg_samp(int id, const samp_par *p);
void gpb_prog_release(prog_t *p);
void gpb_prog_forget(const prog_t *p, uint64_t serial);   // program finalize, submit lock held: drop it from every queue's bindings (serial: the one it retires, or 0; nvn_progsnap.h nvn_prog_bound_gone)
void gpb_prog_prefetch(const prog_t *p);   // makes a new program's shader parts in the background (vka_shader.c)
// New serial (> 0, globally increasing)
uint64_t nvn_new_serial(void);
// Serials handed out from now on are above s (engine/gfx/tests/nvn_replay.m: the objects of a capture keep the live run's serials)
void nvn_serial_floor(uint64_t s);
