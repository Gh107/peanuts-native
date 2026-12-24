// Small synthetic address layout for the production memory SVC tests.
#pragma once
#define DM_GAME_MEM_RESERVE (UINT64_C(0x14400000) + DM_SWITCH_APP_POOL - DM_GAME_APP_POOL)   // with the larger pool a heap region past the profile's
#define DM_GAME_MEM_ALIAS UINT64_C(0x02000000)
#define DM_GAME_STDALLOC_CAP UINT64_C(0)
#define DM_GAME_MEM_STACK UINT64_C(0x01400000)
#define DM_GAME_APP_POOL UINT64_C(0x01000000)
#define DM_GAME_MEM_USED UINT64_C(0x00200000)
#define DM_GAME_SYS_RESOURCE UINT64_C(0x02000000)
#define DM_GAME_PROGRAM_ID UINT64_C(0)
#ifndef DM_SWITCH_APP_POOL   // rt-memory app_pool.rs: the Switch's pool the limit takes past a smaller app_pool; the profile's pool here, so the limit stays at 16 MB (t_svc_memory_switchpool: 24 MB)
#define DM_SWITCH_APP_POOL DM_GAME_APP_POOL
#endif
#ifndef DM_GAME_MEM_MAP_LIMIT
#define DM_GAME_MEM_MAP_LIMIT 1
#endif
