// Which pipeline cache file a run reads after a shader library update (vka_pso.c pc_open_once), free of Vulkan so the Mac's unit test (engine/host/tests/t_android_pckeep.c)
// checks it. The cache file's stamp, <file>.lib, names the library the file was saved with and lists the shaders whose pipelines it holds, each with the hash of its library
// entry (vka_shlib_entry_hash), and an estimate of the stale shaders it also holds. Text:
//   <library id, 16 hex digits>                  (the only line an older host wrote and reads)
//   keep 1 dead <stale shaders> shaders <n>
//   <key, 16 hex digits> <entry hash, 16 hex digits>   (n lines, by key)
// Vulkan's cache finds a pipeline by the driver's hash of the module and state it is given, so an entry of an older library is never used for a changed shader: it only
// takes space, and memory when a driver deserializes every object of a cache it opens (Mesa's vk_pipeline_cache_load: Turnip uploads each shader with its private memory).
// Nothing can take single objects out of a VkPipelineCache, so the stale ones are counted instead: a file of another library is read when the shaders it lists that the
// new library has byte for byte the same (live) outnumber the stale ones (the changed and dropped shaders of this update and of the earlier updates the file was carried
// over) by the ratio DM_VK_PCACHE_KEEP sets; otherwise the run starts empty and its first save replaces the file with this library's pipelines only
// (peanuts-docs/reference/memory.md "A shader library update that threw the pipeline cache away")
#ifndef VKA_PCKEEP_H
#define VKA_PCKEEP_H
#include "../../include/pn_pso.h"
#include <stdlib.h>
#include <string.h>

typedef PnStampEntry vka_pck_ent;
typedef PnCacheStamp vka_pck_stamp;

static inline int vka_pck_reads(int d) { return d == VKA_PCK_SAME || d == VKA_PCK_CARRIED || d == VKA_PCK_UNVERIFIED; }
#endif
