// SPDX-License-Identifier: GPL-3.0-only
//! What the services call of the C host, for a test of them on a computer (`c-services`): weak, so that a test's own comes first.
//! A test that comes to one it did not bring stops there.

macro_rules! not_here {
    ($($name:literal)*) => {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        std::arch::global_asm!(
            ".text",
            $(concat!(".weak ", $name), concat!($name, ":"),)*
            #[cfg(target_arch = "x86_64")]
            "ud2",
            #[cfg(target_arch = "aarch64")]
            "brk #1",
        );
    };
}

not_here! {
    "ALooper_pollOnce" "ALooper_prepare" "ALooper_wake" "ASensorEventQueue_disableSensor" "ASensorEventQueue_getEvents" "ASensorEventQueue_registerSensor" "ASensorManager_createEventQueue" "ASensorManager_destroyEventQueue" "ASensorManager_getDefaultSensor" "ASensorManager_getInstanceForPackage"
    "crash_dump_now" "crash_watch_hold" "dm_audio_reset" "dm_audio_suspend" "dm_backtrace" "dm_fpslocker_plan_active"
    "dm_game_imports" "dm_gfx_suspend" "dm_guest_alias_range" "dm_guest_frame" "dm_guest_heap_range"
    "dm_guest_heap_read" "dm_guest_heap_write" "dm_guest_resume_all" "dm_guest_sleep_ns" "dm_guest_stop_all"
    "dm_guest_stopped_in" "dm_guest_suspend" "dm_guest_write_prepare" "dm_gfx_ctl" "dm_gfx_ctl_env" "dm_gfx_shot_at" "dm_host_helper_qos" "dm_host_lock" "dm_host_work_add" "dm_main_dir" "dm_mod_log"
    "dm_movie_playing" "dm_pcmout_append" "dm_pcmout_close" "dm_pcmout_open" "dm_pcmout_released"
    "dm_pcmout_start" "dm_pcmout_wait" "dm_sdk_major" "dm_sdk_ounce" "dm_thermal_capped" "dm_thread_native_wait" "dm_thread_save_request"
    "dm_thread_service_connect" "dm_thread_service_request" "front_controller_support" "front_text_input" "front_user_select" "guest_clock_freeze_for"
    "guest_clock_read_wait" "guest_ns" "guest_sym_next" "hle_bind_system_event" "hle_clear_system_event" "hle_dup_readable_handle"
    "hle_new_event" "hle_signal_event_handle" "hle_signal_bound_system_event" "hle_signal_system_event" "hle_signal_system_event_binding"
    "hle_system_event_binding" "module_of" "module_sym" "now_ns" "nro_find" "nro_import_stub" "nro_load" "nro_refused"
    "nro_unload"

    "plat_abs_time" "plat_after_ns"
    "plat_clock_ns" "plat_clone_changed" "plat_clone_tree" "plat_cond_timedwait_rel" "plat_device_model" "plat_getxattr"
    "plat_icache_invalidate" "plat_mem_read" "plat_mem_region" "plat_mem_write" "plat_on_signal" "plat_queue_async"
    "plat_queue_create" "plat_queue_drain" "plat_removexattr" "plat_rename_swap" "plat_sem_create" "plat_sem_destroy" "plat_sem_signal" "plat_sem_wait_ns" "plat_setxattr" "plat_sha256"
    "plat_sha256_final" "plat_sha256_init" "plat_sha256_update" "plat_swap_recover" "plat_update_tree" "plat_thread_set_name" "plat_wait_until"
    "svc_guest_range" "vka_frame" "nvn_game_fps" "peanuts_lifecycle" "vka_panel_tick" "vka_pso_pause" "vka_vp_adjust_get" "ZSTD_createDStream" "ZSTD_decompress" "ZSTD_decompressStream"
    "ZSTD_freeDStream" "ZSTD_getErrorName" "ZSTD_getFrameContentSize" "ZSTD_isError"
}

// host_os/imports.rs, gates.rs and module.rs, which have them with `c-imports`
#[cfg(not(feature = "c-imports"))]
not_here! {
    "dm_guest_x18" "dm_main_build_id" "dm_module_base" "eos_standin_on"
    "gate_obs_attached" "gate_obs_max" "gate_obs_present" "gate_obs_set"
}

// `loader.c`'s list of modules: none, and all ready, no frame step, `main.c`'s flags and start, and the renderer's vertex hook
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
std::arch::global_asm!(
    ".data",
    ".p2align 3",
    ".weak dm_fps_state",
    "dm_fps_state: .quad 0",
    ".weak dm_fps_limit_state",
    "dm_fps_limit_state: .quad 0",
    ".weak dm_mods_ready",
    "dm_mods_ready: .quad 1",
    ".weak g_mod",
    "g_mod: .quad 0",
    ".weak g_nmod",
    "g_nmod: .quad 0",
    ".weak g_flag",
    "g_flag: .zero 24",
    ".p2align 3",
    ".weak g_t0_ns",
    "g_t0_ns: .quad 0",
    ".weak vka_vertex_hook",
    "vka_vertex_hook: .quad 0",
    ".text",
);

// rt-multiplayer's node, rt-memory's and rt-scheduler's: a program with those crates has them, this crate's own tests do not
#[cfg(test)]
not_here! {
    "coop_disc_set" "coop_env_node" "coop_ldn_add_accept_filter" "coop_ldn_close_ap" "coop_ldn_close_station"
    "coop_ldn_connect" "coop_ldn_connect_private" "coop_ldn_create_network" "coop_ldn_create_network_private"
    "coop_ldn_destroy_network" "coop_ldn_disconnect" "coop_ldn_disconnect_reason" "coop_ldn_finalize"
    "coop_ldn_initialize" "coop_ldn_ipv4" "coop_ldn_network_config" "coop_ldn_network_info" "coop_ldn_open_ap"
    "coop_ldn_open_station" "coop_ldn_reject" "coop_ldn_scan" "coop_ldn_security_parameter"
    "coop_ldn_set_accept_policy" "coop_ldn_set_advertise" "coop_ldn_state" "coop_role" "coop_room_snap"
    "coop_vnet_bind" "coop_vnet_close" "coop_vnet_connect" "coop_vnet_fcntl" "coop_vnet_getpeername"
    "coop_vnet_getsockname" "coop_vnet_getsockopt" "coop_vnet_ioctl" "coop_vnet_is" "coop_vnet_poll"
    "coop_vnet_recvfrom" "coop_vnet_sendto" "coop_vnet_setsockopt" "coop_vnet_socket" "guest_sym"
    "pn_mem_fb_find_sim_time" "pn_mem_fb_set_tick" "pn_sched_latency_limit" "pn_hal_os_trim" "pn_sched_latency_on" "pn_sched_latency_pad" "pn_sched_latency_poll" "pn_sched_latency_slip"
    "pn_sched_limit_next" "pn_sched_rate_chosen" "pn_sched_rate_held" "pn_sched_rate_limit"
}

// A test without a guest address block has no guest stacks: the same answer as in `rt-scheduler`'s `big_stack.rs`, which asks.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
std::arch::global_asm!(
    ".text",
    ".weak dm_guest_as_contains",
    "dm_guest_as_contains:",
    #[cfg(target_arch = "x86_64")]
    "xor eax, eax",
    #[cfg(target_arch = "aarch64")]
    "mov w0, #0",
    "ret",
);
