// The GPU backend of the NVN layer (C interface; the nvn_*.c files call it, the Vulkan replay in engine/gfx/vk_android implements it): memory pool = placed Vulkan memory, submit = a Vulkan command buffer, sync = a fence on the queue's timeline semaphore.
// Ordering convention (to avoid repeating the GO_MAP_SHARE corrupted-picture mistake of the x86 route): every visible effect of "GPU completion" (sync object ready, event values, counters)
// happens only after the submission has completed on the GPU; the completion thread runs those effects and only then publishes the fence as done, and CPU-side waits look only at that value (vka_dev.c "Fences").
#pragma once
#include <stdint.h>
#include <stddef.h>

void gpb_set_depth_zero(int on);          // NVN depth mode: 1 = near is 0 (D3D / Vulkan), 0 = near is -w (GL, NVN's default); picks the shaders' depth convention in the pipeline key (vka_draw.c gl_depth)
void gpb_set_origin_lower_left(int on);   // NVN window origin: 1 = lower left (GL, NVN's default), 0 = upper left (D3D / Vulkan); lower left flips the viewport (vka_draw.c)
void gpb_set_queue_origin_lower_left(int on); // Raster flip captured at NVN queue creation; selected under the submit lock.
void gpb_set_present_origin_lower_left(int on);   // the presented window's origin, captured at nvnWindowInitialize (nvn_present.c); the present and raw screenshots flip by it
void bf_want_note(const char *key);

// Memory pool: [mem, mem+size) is expanded outward to page boundaries to build a zero-copy buffer; look up the buffer and offset by GPU address (= CPU address)
void gpb_pool_add(const void *mem, uint64_t size);
void gpb_pool_del(const void *mem, uint64_t size);
// The GPU is given an address in [addr, addr+len) (a buffer, a pool's or a texture's address, a linear texture): the Vulkan replay places the pools there that it has not placed
// yet, or the parts of a large pool that [addr, addr+len) touches (vka_mem.c; why names the ask in its log lines)
void gpb_pool_need(const void *addr, uint64_t len, const char *why);
void gpb_pool_place(const void *addr, uint64_t len, const char *why);   // as gpb_pool_need for a range the GPU never needs in one piece (a texture's storage): its parts are placed, never joined (vka_mem.c)
int vka_mem_tex_pool_deferred(uint64_t size);          // vka_mem.c: 1 when addressed non-linear texture pools stay deferred while gmem_map is inactive
void vka_mem_tex_pool_defer_note(uint64_t addr, uint64_t size);   // vka_mem.c: remember a deferred texture range to materialize when gmem_map turns on
int nvn_shader_pools_deferred(void);                 // nvn_shpool.c "Shader-code pools": 1 = SHADER_CODE pools are not placed for their address (DM_VK_PLACE_SHADER_POOLS=0)
int nvn_shader_code_readable(uint64_t a, uint64_t n);   // nvn_shpool.c: [a, a+n) lies in one live shader-code pool of its table (read on the CPU as guest memory)
// memory pool Finalize: evict the textures built on this pool (pool object address) from the storage-sharing table
void gpb_alias_drop_pool(const void *pool);
int gpb_addr(uint64_t addr, uint64_t len, void **buf, uint64_t *off);   // 1 on success; buf is the VkBuffer that holds the range, off the offset in it

// One submit: begin -> several operations -> commit (returns the fence value at which this submit completes)
void gpb_prepare(void);                                // the first submission's prepare step (prewarm, pipeline prebuild): no GPU work, called outside the graphics gate
void pn_nvn_rec_note_waits(void);                     // crates/rt-nvn/src/record/sync.rs: a fence or wait recorded by the title or decoded from a capture
_Bool pn_nvn_rec_waits(void);                         // an NVN list has recorded one; the Vulkan submitter needs the dependency scan
void gpb_sub_begin(void);
void gpb_queue_activate(uint64_t serial);              // submit lock held: restore this queue's persistent GPU state
void gpb_queue_forget(uint64_t serial);                // finalize: discard its state, including guest object pointers
uint64_t gpb_sub_commit(void);

uint64_t gpb_last_fence(void);                       // Fence value of the most recent submit (0 = never submitted)
uint64_t gpb_acquire_fence(uint64_t presented);       // The fence a window acquire sync waits for (presented: the last fence reserved when that image was last presented; vka_present.c)
void gpb_queue_wait_fence(uint64_t serial, uint64_t fence);   // QueueWaitSync on a fenced sync: that queue's later work runs after the fence's submission (vka_worker.c)
void gpb_event_cpu_signal(void);                     // EventSignal wrote an event word on the CPU: a queue waiting for it may go on (vka_worker.c)
int gpb_wait(uint64_t fence, uint64_t timeout_ns);   // Returns 1 when the GPU has completed up to fence, 0 on timeout
int gpb_wait_acq(uint64_t fence, uint64_t timeout_ns);   // the same for a sync WindowAcquireTexture handed out (its own line in the wait ledger, DM_NVN_WAITS)
void gpb_finish(void);                               // Wait for all submitted commands to complete
void gpb_drain(void);                                // Wait for all commands on the queue (including presents) to complete: submit an empty command buffer and wait for it
void gpb_present_wait(uint64_t ticket);   // as in nvn_obj.h: wait until that present has been handed to the GPU
