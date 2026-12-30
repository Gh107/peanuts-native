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
    "diag_flush_repeats" "dm_aoc_usable" "dm_applet_enter" "dm_applet_leave" "dm_audio_suspend" "dm_cheats_keys"
    "dm_gfx_suspend" "dm_guest_alias_range" "dm_guest_as_contains" "dm_guest_heap_range" "dm_guest_heap_read"
    "dm_guest_heap_write" "dm_guest_resume_all" "dm_guest_sleep_ns" "dm_guest_stop_all" "dm_guest_stopped_in"
    "dm_guest_write_prepare" "dm_main_build_id" "dm_main_dir" "dm_pcmout_append" "dm_pcmout_close" "dm_pcmout_open"
    "dm_pcmout_released" "dm_pcmout_start" "dm_pcmout_wait" "dm_rec_finish" "dm_thread_native_wait"
    "dm_thread_service_connect" "eos_standin_on" "front_text_input" "front_user_select" "guest_clock_freeze_for"
    "guest_clock_read_wait" "guest_ns" "guest_sym_next" "hle_bind_system_event" "hle_dup_readable_handle"
    "hle_new_event" "hle_signal_event_handle" "hle_signal_system_event" "hle_signal_system_event_binding"
    "hle_system_event_binding" "module_of" "module_sym" "now_ns" "nro_find" "nro_import_stub" "nro_load" "nro_refused"
    "nro_unload" "plat_after_ns" "plat_clock_ns" "plat_icache_invalidate" "plat_mem_read" "plat_mem_region"
    "plat_mem_write" "plat_on_signal" "plat_queue_async" "plat_queue_create" "plat_queue_drain" "plat_sha256"
    "svc_guest_range"
}

// `loader.c`'s list of modules: none
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
std::arch::global_asm!(
    ".data",
    ".p2align 3",
    ".weak g_mod",
    "g_mod: .quad 0",
    ".weak g_nmod",
    "g_nmod: .quad 0",
    ".text",
);

// rt-multiplayer's node and rt-scheduler's: a program with those crates has them, this crate's own tests do not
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
}
