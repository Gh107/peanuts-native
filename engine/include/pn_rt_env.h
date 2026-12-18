// Peanuts Native - Single-boundary runtime environment snapshot interface
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
#pragma once

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "pn_engine_config.h"

static inline void pn_env_init(void) { pn_rt_env_init(); }
static inline void pn_env_refresh(void) { pn_rt_env_refresh(); }
static inline const char *pn_env_get(const char *key) { return pn_rt_env_get(key); }
static inline const char *pn_env_temp(void) { return pn_rt_config_str(PnConfigStrId_Temp); }   // DM_TEMP as rt-config resolves it: a folder the process can write (crates/rt-config/src/temp_dir.rs)
static inline void pn_env_set_override(const char *key, const char *val) { pn_rt_env_set_override(key, val); }
#else
#include <stdlib.h>

static inline void pn_env_init(void) {}
static inline void pn_env_refresh(void) {}
static inline const char *pn_env_get(const char *key) { return key ? getenv(key) : NULL; }
static inline const char *pn_env_temp(void) { return pn_env_get("DM_TEMP"); }
static inline void pn_env_set_override(const char *key, const char *val) { (void)key; (void)val; }
#endif
