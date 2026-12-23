// NVN textures: what of them reaches the replay or the host: Initialize and Finalize, flush-tracked textures, read / write texels, copy mirrors, native images. The builders, the views and
// the queries: crates/rt-nvn/src/textures.rs and samplers.rs
#include "nvn_internal.h"

// ---------- Textures ----------
#define TB(b) ((tex_builder_t *)(b))
// The texture's attributes are the GL texture's (the console's driver takes them from it, and the game sets none): kept in the builder, which TextureInitialize copies
NVN(nvnTextureBuilderSetGLTextureName, void, NVNtextureBuilder *b, uint32_t name) {
    TB(b)->gl_name = 0;
    nvn_texdesc d = TB(b)->d;
    if (name && nvn_gl_tex_desc(name, &d)) { TB(b)->d = d; TB(b)->gl_name = name; }
}
#define TX(t) ((tex_t *)(t))
// Textures the CPU fills in place, marked CPU-written by the flush that publishes them: crates/rt-nvn/src/flushed_textures.rs. The profile's tex_flush_upload is off by default: in another game
// a flushed range could cover an image a shader writes, whose GPU content the upload would replace. Texture follow (Android vka_texfollow.h, DM_VK_TEX_FOLLOW, on by default there): textures are
// registered for every game while the rule is on, and a flush marks one through gpb_tex_flushed (the rule's checks against GPU-written storage) unless tex_flush_upload is in force (tfu_key: mode 2 ignores it)
static int tfu_key(void) { return DM_GAME_TEX_FLUSH_UPLOAD && nvn_tex_follow() < 2; }
static int ft_on(void) { return tfu_key() || nvn_tex_follow(); }
static void ft_add(const tex_t *t) { if (ft_on()) pn_nvn_ft_add(t); }
int nvn_ft_tracked(uint64_t serial) { return ft_on() && pn_nvn_ft_has(serial); }   // registered and not resolved yet (nvn_tex_mirror_t2t)
void ft_flush(const uint8_t *a, uint64_t n) { if (ft_on()) pn_nvn_ft_flush((uint64_t)(uintptr_t)a, n, tfu_key() ? gpb_tex_cpu_written : gpb_tex_flushed); }
void nvn_ft_stats(uint64_t *registered, uint64_t *marks) { pn_nvn_ft_stats(registered, marks); }
__attribute__((weak)) int dm_codec_is_video_mem(const void *mem, uint64_t size, uint32_t *stride) { (void)mem; (void)size; (void)stride; return 0; }
__attribute__((weak)) int vka_mem_tex_pool_deferred(uint64_t size) { (void)size; return 0; }
__attribute__((weak)) void vka_mem_tex_pool_defer_note(uint64_t addr, uint64_t size) { (void)addr; (void)size; }
NVN(nvnTextureInitialize, NVNboolean, NVNtexture *t, const NVNtextureBuilder *b) {
    const tex_builder_t *s = (const tex_builder_t *)b; tex_t *o = TX(t);
    // Re-initializing a texture object that is still live (without a Finalize first): release the host texture of the old serial first. SMBW re-initializes its transient render targets on the same object every frame and never Finalizes them;
    //   previously every init created a new private MTLTexture and the old one stayed in the serial table forever, so GPU memory grew about 13 MB per frame (killed by the memory watchdog at 24 GB)
    if (o->magic == MAGIC('T', 'E', 'X', 0) && o->serial) { static uint64_t n; if (!n++) LOG("[nvn] TextureInitialize on a texture object that is still live (no Finalize): releasing the old host texture (first case ser=%llu)", (unsigned long long)o->serial); nvn_gl_tex_release(o->serial); gpb_tex_release(o); }   // nvn_gl_tex_release (GL interop)
    memset(o, 0, sizeof *o);
    o->magic = MAGIC('T', 'E', 'X', 0); o->d = s->d; o->pool = s->pool; o->off = s->off;
    o->has_layout = s->has_layout; memcpy(o->layout, s->layout, 8); o->modes = s->modes; o->swz = s->swz;
    const bool sw2 = dm_sdk_ounce() != 0;   // the order inside a GOB
    nvn_tex_layout(&o->d, sw2, &o->L);
    o->mem = s->pool && s->pool->mem ? s->pool->mem + s->off : NULL;
    uint32_t vstride = 0;
    if (o->mem && !(o->d.flags & (NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET)) &&
        dm_codec_is_video_mem(o->mem, o->L.size, &vstride)) {
        o->d.flags |= NVN_TEXTURE_FLAGS_LINEAR;
        if (!o->d.stride) o->d.stride = vstride ? vstride : 7680;
        nvn_tex_layout(&o->d, sw2, &o->L);
    }
    o->serial = nvn_new_serial(); gpb_tex_init(o);
    if (s->gl_name) nvn_gl_tex_bind(o->serial, s->gl_name);   // GL interop: no storage, the image is the GL texture's
    if (o->mem) pn_nvn_pool_used(o->pool, PnNvnPoolUse_Texture, o->off, o->L.size);
    if (o->mem && shp_data(SHK_TEX, (uint64_t)(uintptr_t)o->mem, o->L.size)) gpb_pool_place(o->mem, o->L.size, nvn_fmt_why(o->d.format, "a texture in a shader-code pool", "a texture in a shader-code pool, block-compressed"));   // (Shader-code pools: a texture is a data use) placed, never joined (vka_mem.c gpb_pool_place)
    if (o->mem && o->d.flags & (NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET)) gpb_pool_need(o->mem, o->L.size, "a linear texture");   // its GPU content is copied back into the storage (vka_tex_writeback)
    static int tbuf_place = -1; if (tbuf_place < 0) { const char *e = pn_env_get("DM_VK_TBUF"); tbuf_place = !(e && e[0] == '0'); }   // (DM_VK_TBUF=0: buffer textures unbound, as before)
    if (o->mem && o->d.target == NVN_TEXTURE_TARGET_BUFFER && tbuf_place) {   // the GPU reads and writes a buffer texture's storage itself (rt-vk-backend texture/buffers.rs: a texel buffer view over it, or rows copied from it)
        int bw, bh, bpb = nvn_fmt_bpb(o->d.format, &bw, &bh); uint64_t n = bpb > 0 ? (uint64_t)o->d.width * (uint64_t)bpb : 0;
        gpb_pool_need(o->mem, n > o->L.size ? n : o->L.size, "a buffer texture");
    }
    {   // DM_NVN_TEXINFO=WxH also logs every texture of that size as it is initialized (render targets included): which ones share storage, and how their descriptions differ
        static int ti = -1; static uint32_t tw, th;
        if (ti < 0) { const char *e = pn_env_get("DM_NVN_TEXINFO"); ti = e && sscanf(e, "%ux%u", &tw, &th) == 2; }
        if (ti && o->d.width == tw && o->d.height == th) { static uint64_t n; if (n++ < 200) LOG("[nvn] TEXINFO init ser=%llu mem=%p pool=%p(mem %p size %#llx flags %#x) off=%#llx target=%d format=%#x flags=%#x samples=%d %ux%ux%u levels=%u stride=%u size=%#llx",
            (unsigned long long)o->serial, (void *)o->mem, (void *)o->pool, o->pool ? (void *)o->pool->mem : NULL, o->pool ? (unsigned long long)o->pool->size : 0ull, o->pool ? o->pool->flags : 0,
            (unsigned long long)o->off, o->d.target, o->d.format, o->d.flags, o->d.samples, o->d.width, o->d.height, o->d.depth, o->d.levels, o->d.stride, (unsigned long long)o->L.size); }
    }
    // See SetPackagedTextureData. Linear textures are not re-uploaded as packaged: they are created on the pool buffer (tex_linear), whatever the pool's CPU access, and read what was copied in
    if (s->pkg_data && o->mem) {
        memcpy(o->mem, s->pkg_data, o->L.size);
        if (!(o->d.flags & (NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET))) gpb_tex_cpu_written(o);
    }
    OLOG("Texture %p %ux%ux%u lv%u fmt=%#x tgt=%d flags=%#x size=%#llx", (void *)t, o->d.width, o->d.height, o->d.depth,
         o->d.levels, o->d.format, o->d.target, o->d.flags, o->L.size);
    ft_add(o);
    return 1;
}
NVN(nvnTextureFinalize, void, NVNtexture *t) { pn_nvn_ft_forget(TX(t)->serial); nvn_gl_tex_release(TX(t)->serial); gpb_tex_release(TX(t)); TX(t)->magic = 0; }   // nvn_gl_tex_release (GL interop)
// The queries below are used by Engage (Unity) at startup: it calls MemoryPoolMap on "the pool the texture / buffer lives in", and with a stub returning 0 it dereferenced a null pool and crashed
// The GPU address of the texture's storage (DRAGON QUEST XI S, Unreal Engine 4.18, asks for it at start): pool address + offset, the same address space as nvnMemoryPoolGetBufferAddress
NVN(nvnTextureGetTextureAddress, NVNtextureAddress, const NVNtexture *t) {
    const tex_t *o = CTX(t);
    if (o->pool && o->pool->mem) {
        int can_defer = !(o->d.flags & (NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET))
            && o->d.target != NVN_TEXTURE_TARGET_BUFFER;
        if (can_defer && vka_mem_tex_pool_deferred(o->pool->size)) {
            vka_mem_tex_pool_defer_note((uint64_t)(uintptr_t)(o->pool->mem + o->off), o->L.size);
        } else {
            gpb_pool_need(o->pool->mem + o->off, o->L.size, nvn_fmt_why(o->d.format, "a texture's address", "a texture's address, block-compressed"));
        }
    }
    return o->pool ? (NVNtextureAddress)(o->pool->mem + o->off) : 0;
}
// CPU texture read (NVN ReadTexels): for packaged textures the pool memory is the ground truth (de-layout and read directly); GPU-written textures are read back from the Vulkan image (vka_tex_sync.c gpb_read_texels)
static void read_texels(const tex_t *o, const view_t *v, const NVNcopyRegion *r, uint8_t *dst, ptrdiff_t row, ptrdiff_t img) {
    int bw, bh, bpb = nvn_fmt_bpb(o->d.format, &bw, &bh);
    uint32_t wb = (uint32_t)((r->width + bw - 1) / bw) * bpb, hb = (uint32_t)(r->height + bh - 1) / bh;
    if (!row) row = wb;
    if (!img) img = row * hb;
    unsigned level = v && v->set_levels ? (unsigned)v->base_level : 0, layer0 = v && v->set_layers ? (unsigned)v->min_layer : 0;
    gpb_read_texels(o, level, layer0, r, dst, (size_t)row, (size_t)img);
}
NVN(nvnTextureReadTexels, void, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, void *dst) {
    read_texels(CTX(t), (const view_t *)v, r, dst, 0, 0);
}
NVN(nvnTextureReadTexelsStrided, void, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, void *dst, ptrdiff_t row, ptrdiff_t img) {
    read_texels(CTX(t), (const view_t *)v, r, dst, row, img);
}

// ---------- Samplers ----------
NVN(nvnSamplerInitialize, NVNboolean, NVNsampler *s, const NVNsamplerBuilder *b) {
    // Older NVN headers (SDK <= 10, NVN 53) declare NVNsampler as 0x60 bytes and agl hashes bytes 0x08..0x5f to deduplicate sampler pool entries;
    // newer SDKs (NVN 55+) shrank NVNsampler to 0x30 bytes. Zero the full object for this SDK so trailing bytes never hold stack garbage.
    int m = dm_sdk_major();   // NVNsampler layout for agl, #521 (0.1.8)
    memset(s, 0, m > 0 && m <= 10 && !dm_sdk_ounce() ? 0x60 : sizeof(NVNsampler));
    samp_t *o = (samp_t *)s; o->magic = MAGIC('S', 'M', 'P', 0); o->p = ((const samp_builder_t *)b)->p; return 1;
}

// ---------- Native images ----------
// A decoded video picture as a texture (nn::gs::NativeImageHandle → nvnNativeImage → nvnTextureInitializeFromNativeImage; Fire Emblem Fortune's Weave's movies, main+0x1900da8, RGBA8). These are not in
// the proc table: the game imports them by name from the sdk. Upstream's handle comes from nn::codec's pool (hle_codec_video.c, not on this branch: dm_native_image is the weak stub below), which keeps the picture as RGBA in the game's pool memory: a linear texture
// over a memory pool of that memory then reads each new picture with no upload. GameChat's camera pictures come the same way (hle_misc.c dm_chat_camera_image: Mario Kart World 1.8.0 makes
// textures of its camera storage at boot and aborts if one fails; with no camera they stay black)
__attribute__((weak)) int dm_chat_camera_image(uint32_t handle, uint8_t **mem, uint64_t *size, uint32_t *w, uint32_t *h, uint32_t *stride) { (void)handle; (void)mem; (void)size; (void)w; (void)h; (void)stride; return 0; }   // hle_misc.c
__attribute__((weak)) int dm_native_image(uint32_t handle, uint8_t **mem, uint64_t *size, uint32_t *w, uint32_t *h, uint32_t *stride) { (void)handle; (void)mem; (void)size; (void)w; (void)h; (void)stride; return 0; }   // hle_codec_video.c; graphics unit tests have no decoder
typedef struct { NVNdevice *dev; uint32_t handle; NVNformat format; } native_builder_t;   // the game gives the builder 0x100 bytes
typedef struct { NVNdevice *dev; uint32_t handle; NVNformat format; uint32_t has_pool; NVNmemoryPool pool; } native_image_t;   // and the image 0x200 (main+0x1900de0: its texture is 0x200 further on)
_Static_assert(sizeof(native_image_t) <= 0x200, "the game's NVNnativeImage");
HLE_FORCE("_Z32nvnNativeImageBuilderSetDefaultsP21NVNnativeImageBuilder", "native images are the host's", void, h_ni_defaults, native_builder_t *b) { NVNdevice *d = b->dev; memset(b, 0, sizeof *b); b->dev = d; }   // the game sets the device first
HLE_FORCE("_Z30nvnNativeImageBuilderSetDeviceP21NVNnativeImageBuilderP9NVNdevice", "native images are the host's", void, h_ni_device, native_builder_t *b, NVNdevice *d) { b->dev = d; }
HLE_FORCE("_Z41nvnNativeImageBuilderSetNativeImageHandleP21NVNnativeImageBuilderN2nn2gs17NativeImageHandleE", "native images are the host's", void, h_ni_handle, native_builder_t *b, uint32_t h) { b->handle = h; }
HLE_FORCE("_Z40nvnNativeImageBuilderSetMemoryPermissionP21NVNnativeImageBuilder30NVNnativeImageMemoryPermission", "native images are the host's: the permission has no meaning there", void, h_ni_perm, native_builder_t *b, int p) { (void)b; (void)p; }
HLE_FORCE("_Z30nvnNativeImageBuilderSetFormatP21NVNnativeImageBuilder9NVNformat", "native images are the host's", void, h_ni_format, native_builder_t *b, NVNformat f) { b->format = f; }
HLE_FORCE("_Z24nvnNativeImageInitializeP14NVNnativeImagePK21NVNnativeImageBuilder", "native images are the host's", NVNboolean, h_ni_init, native_image_t *i, const native_builder_t *b) {
    i->dev = b->dev; i->handle = b->handle; i->format = b->format; i->has_pool = 0;
    return 1;
}
HLE_FORCE("_Z22nvnNativeImageFinalizeP14NVNnativeImage", "native images are the host's", void, h_ni_fini, native_image_t *i) {
    if (i->has_pool) h_nvnMemoryPoolFinalize(&i->pool);
    i->has_pool = 0;
}
HLE_FORCE("_Z35nvnTextureInitializeFromNativeImageP10NVNtextureP14NVNnativeImage", "a linear texture over the picture's memory", NVNboolean, h_ni_texture, NVNtexture *t, native_image_t *i) {
    uint8_t *mem; uint64_t size; uint32_t w, h, stride;
    if (!dm_native_image(i->handle, &mem, &size, &w, &h, &stride) && !dm_chat_camera_image(i->handle, &mem, &size, &w, &h, &stride)) { LOG("[RED] nvnTextureInitializeFromNativeImage: handle %#x names no picture", i->handle); return 0; }
    if (!i->has_pool) {
        // A pool over the game's buffer: placement needs whole pages (an overlap with one of the game's own pools is not checked)
        if (((uintptr_t)mem | size) & 0xFFF) LOG("[RED] nvnTextureInitializeFromNativeImage: handle %#x: picture memory %p of %#llx bytes is not whole 4 KiB pages; its pool may not be placed", i->handle, (void *)mem, (unsigned long long)size);
        NVNmemoryPoolBuilder pb; h_nvnMemoryPoolBuilderSetDefaults(&pb); h_nvnMemoryPoolBuilderSetDevice(&pb, i->dev); h_nvnMemoryPoolBuilderSetStorage(&pb, mem, size);
        h_nvnMemoryPoolBuilderSetFlags(&pb, NVN_MEMORY_POOL_FLAGS_CPU_UNCACHED | NVN_MEMORY_POOL_FLAGS_GPU_CACHED);
        if (!h_nvnMemoryPoolInitialize(&i->pool, &pb)) return 0;
        i->has_pool = 1;
    }
    tex_builder_t tb = {.dev = i->dev, .pool = (pool_t *)&i->pool,
                        .d = {.target = NVN_TEXTURE_TARGET_2D, .format = i->format, .flags = NVN_TEXTURE_FLAGS_LINEAR, .width = w, .height = h, .depth = 1, .levels = 1, .stride = stride}};
    return h_nvnTextureInitialize(t, (const NVNtextureBuilder *)&tb);
}

// CPU texture write (NVN WriteTexels) and the GPU's copies made in the storage as well: crates/rt-texture/src/write_texels.rs
static PnTexStored stored(const tex_t *t, unsigned level, unsigned layer, const NVNcopyRegion *r) {
    return (PnTexStored){t->d, t->L, t->mem, level, layer, {r->xoffset, r->yoffset, r->zoffset}, {r->width, r->height, r->depth}};
}
static void write_texels(const tex_t *t, const view_t *v, const NVNcopyRegion *r, const uint8_t *src, size_t row, size_t img) {
    unsigned level = v && v->set_levels ? (unsigned)v->base_level : 0, layer0 = v && v->set_layers ? (unsigned)v->min_layer : 0;
    PnTexStored to = stored(t, level, layer0, r);
    PnTexWritten done = pn_tex_write_texels(&to, src, &row, &img, dm_guest_write_prepare);
    if (done == PnTexWritten_Region) gpb_tex_write_region(t, level, layer0, r, src, row, img);
    if (done == PnTexWritten_Storage) gpb_tex_cpu_written(t);
}
NVN(nvnTextureWriteTexels, void, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, const void *src) { write_texels(CTX(t), (const view_t *)v, r, src, 0, 0); }
// with the source's row and image strides in bytes (0 = tightly packed, as WriteTexels)
NVN(nvnTextureWriteTexelsStrided, void, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, const void *src, ptrdiff_t row, ptrdiff_t img) {
    write_texels(CTX(t), (const view_t *)v, r, src, (size_t)row, (size_t)img);
}
int nvn_tex_mirror_t2t(const tex_t *s, unsigned sl, unsigned ss, const NVNcopyRegion *sr, const tex_t *d, unsigned dl, unsigned ds, const NVNcopyRegion *dr) {
    PnTexStored from = stored(s, sl, ss, sr), to = stored(d, dl, ds, dr);
    return pn_tex_mirror_copy(&from, &to, dm_guest_write_prepare) ? 0 : -1;
}
// The movie decoder's native-texture output (DecoderMode 2, hle_movie.c): a whole frame into level 0 of the client texture, as WriteTexels does; returns the texture format, or −1 when the object is not a texture
int nvn_host_write_texture(const void *nvntex, const void *src, int w, int h, size_t row, int *tw, int *th) {
    const tex_t *t = nvntex;
    uint32_t mg = 0;   // the value the client gives is not necessarily a pointer: test-read first
    if (!t || (uintptr_t)t & 7 || plat_mem_read((uint64_t)(uintptr_t)t, &mg, 4)) return -1;
    if (t->magic != MAGIC('T', 'E', 'X', 0)) return -1;
    if (tw) *tw = (int)t->d.width;
    if (th) *th = (int)t->d.height;
    int bw, bh, bpb = nvn_fmt_bpb(t->d.format, &bw, &bh);
    // src holds h rows of row bytes: a row of a format wider than the frame's 4 bytes a texel would read past its end
    if (src && w > 0 && (size_t)((w + bw - 1) / bw) * bpb > row) {
        ONCE_LOG("[RED] movie: client texture format %#x has %d bytes a block, the frame 4 a texel, not written", t->d.format, bpb);
        return (int)t->d.format;
    }
    if (src) { NVNcopyRegion r = {0, 0, 0, w, h, 1}; write_texels(t, NULL, &r, src, row, 0); }
    return (int)t->d.format;
}
