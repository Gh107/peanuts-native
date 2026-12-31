// Bootstrap: after loading the modules, initialize the SDK runtime in the real order of nn::init::Start (sdk+0x2b0470) in the SDK, then enter nnMain.
#include "dm.h"
#include "front.h"
#include "../include/pn_memory.h"
#include "../include/pn_nvn.h"
#include "game_args.h"
#include "../gfx/nvn/dmsh_chain.h"
#include <stdatomic.h>
#include <sys/resource.h>
#ifndef DM_MOD_LIBS
#define DM_MOD_LIBS ""
#endif
void probe_install(void); void hid_keys_init(void); void stubs_report(void); void crash_install(void); void guest_thread_init(void); void guest_gate_stack(int own_stack); uint32_t svc_thread_main_init(void);
typedef void (*fn0)(void); typedef void (*fn2)(uint64_t, uint64_t); typedef void (*fnp)(void *);
static void *req(const char *n){ void *p=guest_sym(n); if(!p) die("missing symbol %s", n); return p; }
static char *g_argv[64] = {"game"}; static int g_argc = 1;   // Game arguments: argv[0] is fixed to "game", and whatever follows "--" is appended as is (else the profile's game_args), then DM_GAME_ARGS_ADD's words (on a real device nn::init takes them from the process argument area and hands them to the SDK through SetHostArgc/Argv)
static void guest_main(void) {
    guest_thread_init();
    guest_gate_stack(0);   // the guest code runs on this thread's own stack: its SVCs get a stack of their own
    module_t *m = g_mod, *end = g_mod + g_nmod; while (m < end && strcmp(m->name, "main")) m++;
    const PnDecoderMain *decoder = m == end ? NULL : &(PnDecoderMain){{m->base, m->text_end, m->ro_off, m->data_off}, module_sym(m, "LZ5_decompress_safe")};
    pn_hz_decoder_run(decoder, false);   // DM_OODLE_SERVE tool mode: the game's own Oodle decoder over stdin / stdout (rt-horizon/src/decoder_run.rs, exits when the input ends)
    uint32_t hmain = svc_thread_main_init();   // Main thread handle: x0 of nnosInitialize (stored in an sdk global, used by ThreadManagerImplByHorizon); x1 = pointer to the argument area
    // As Start does: _init_libc1 = __nnmusl_init_locks (makes the stdio locks recursive; without it putc deadlocks) + __init_ssp. Of rtld's three callbacks only B, each module's DT_INIT, is needed (A sets an rtld flag, C runs destructors)
    ((fn0)req("_init_libc0"))();
    LOG(">>> nnosInitialize"); ((fn2)req("nnosInitialize"))(hmain, 0);
    { void dm_legacy_stack_region(void); dm_legacy_stack_region(); }   // redirect a legacy fixed stack range after Horizon initialization
    ((fn0)req("_init_libc1"))();
    LOG(">>> nninitInitializeSdkModule"); ((fn0)req("nninitInitializeSdkModule"))();
    // The game arguments are in place before nninitStartup, as on hardware: Unreal Engine's (Octopath Traveler 0, main+0x12afc) reads its memory options there (-SwitchVirtualAddressSpaceSize=)
    ((fnp)req("_ZN2nn2os11SetHostArgcEi"))((void *)(uint64_t)g_argc);
    ((fnp)req("_ZN2nn2os11SetHostArgvEPPc"))(g_argv);
    LOG(">>> nninitStartup"); ((fn0)req("nninitStartup"))();
    ((fn0)req("_init_libc2"))();
    run_module_inits();   // rtld callback B: each module's DT_INIT (global constructors)
    { void dm_guest_spawn_selftest(void); dm_guest_spawn_selftest(); }   // DM_GUEST_SPAWN_TEST self-test of host-created guest threads (rt-scheduler guest_thread.rs)
    pn_hz_decoder_run(decoder, true);   // DM_OODLE_SERVE with a decoder that needs the game's malloc (LZ5), and DM_OODLE_JOB: decode a job file and exit (for the offline shader tools)
    LOG(">>> nnMain"); ((fn2)req("nnMain"))((uint64_t)g_argc, (uint64_t)g_argv);
    LOG("nnMain returned");
}
struct dm_flags g_flag;
uint64_t g_t0_ns;
static void flags_init(void) {
    g_flag.thr = !!pn_env_get("DM_THR"); g_flag.svc = !!pn_env_get("DM_SVC"); g_flag.fs = !!pn_env_get("DM_FS");
    g_flag.dbg = !!pn_env_get("DM_DBG"); g_flag.imports = !!pn_env_get("DM_IMPORTS");
    g_flag.bootprof = !!pn_env_get("DM_BOOTPROF");
}
static uint64_t proc_start_mono_ns(void) {   // Zero point of the boot timeline = process creation time (p_starttime from sysctl KERN_PROC_PID, wall clock) converted to the now_ns monotonic time base; same definition on Mac / iOS
    uint64_t mono = now_ns(); int64_t age = plat_process_age_ns();
    return age > 0 ? mono - (uint64_t)age : mono;
}
// Host loading: read the NSO, relocate, forced take-over, probes / tick gate / keys, start prefetch. By default it runs synchronously in main; dm_host_preload_start(same arguments), at the very start of the process, runs it on a background thread.
static pthread_key_t g_race_keys[512];
static unsigned g_race_n, g_race_want;
static void *keyrace_thread(void *unused) {
    (void)unused;
    for (unsigned i = 0; i < g_race_want; i++) if (pthread_key_create(&g_race_keys[g_race_n++], NULL)) break;
    return NULL;
}
static void fastboot_apply(void) {   // DM_FASTBOOT=1 (test runs): sets the profile's fastboot_env switches (KEY=VALUE, separated by spaces: scripted input and markers that take a run to its test scene as fast as the game allows) that the environment (or env.txt) does not set already
    const char *e = pn_env_get("DM_FASTBOOT"); if (!e || !strcmp(e, "0")) return;
    if (!*DM_GAME_FASTBOOT_ENV) { LOG("[RED] DM_FASTBOOT: the game profile has no fastboot_env"); return; }
    char *s = strdup(DM_GAME_FASTBOOT_ENV), *save = NULL; if (!s) return;
    for (char *kv = strtok_r(s, " ", &save); kv; kv = strtok_r(NULL, " ", &save)) {
        char *eq = strchr(kv, '='); if (!eq) continue; *eq = 0;
        if (!strncmp(kv, "PN_ONLINE", 9) || !strncmp(kv, "PN_NEXTENDO_", 12)) { LOG("[RED] DM_FASTBOOT: %s: online play's keys are the launcher's, not taken", kv); continue; }   // PEANUTS (dev.peanuts.online.OnlineEnv)
        int had = pn_env_get(kv) != NULL;
        if (!had) { setenv(kv, eq + 1, 0); pn_env_set_override(kv, eq + 1); }
        LOG("DM_FASTBOOT: %s=%s%s", kv, had ? pn_env_get(kv) : eq + 1, had ? " (set by the environment, kept)" : "");
    }
    free(s);
}
static void host_preload(int argc, char **argv) {
    pn_env_refresh();
#ifdef DM_RUNTIME_PROFILE   // PEANUTS: generic host (-PnxGenericHost=true) loads the title profile (DM_PROFILE_PATH; optional DM_PROFILE_SEED: vk_prewarm.bin) before DM_GAME_* reads.
    { const char *pp = pn_env_get("DM_PROFILE_PATH");
      if (!pp || !*pp) die("[RED] DM_RUNTIME_PROFILE build with no DM_PROFILE_PATH: the generic host has no game profile to load");
      const char *err = profile_rt_load(pp);
      if (err) die("[RED] profile: %s (%s)", err, pp);
      { char ov[256]; profile_rt_env_overrides(ov, sizeof ov); if (*ov) LOG("profile: environment overrides %s", ov); }
      const char *sw = profile_rt_load_seed(pn_env_get("DM_PROFILE_SEED"));
      if (sw) LOG("[RED] %s", sw);
    }
    const void *steps = g_profile.fps_steps, *versions = g_profile.display_versions; uint32_t nversions = g_profile.ndisplay_versions;
#else   // a host of one game has the lists in its header
    static const PnFpsStepsRow steps[] = DM_GAME_FPS_STEPS;
    static const PnDisplayVersion versions[] = {DM_GAME_DISPLAY_VERSIONS};
    const uint32_t nversions = sizeof versions / sizeof *versions;
#endif
    g_t0_ns = proc_start_mono_ns();
    fastboot_apply();
    pn_hz_host_os_init(DM_GAME_ENV, DM_GAME_PROGRAM_ID, DM_GAME_ID, DM_GAME_ROMFS_SUBST);   // the game's getenv, getentropy, files and saves (rt-horizon/src/host_os.rs)
    pn_hz_ikb_profile(DM_GAME_IKB_APPEAR_DELAY, DM_GAME_IKB_WORD_GUARD);   // the inline keyboard (rt-horizon/src/host_os/swkbd.rs)
    pn_hz_movie_profile(DM_GAME_AVC_LOW_LATENCY, DM_GAME_MOVIE_NV12_COLORSPACE);   // the movies (rt-horizon/src/host_os/movie.rs)
    pn_nvn_profile(&(PnNvnProfile){.app_pool = DM_GAME_APP_POOL, .key_skip_offset = DM_GAME_SHADER_KEY_SKIP_OFF, .key_skip_length = DM_GAME_SHADER_KEY_SKIP_LEN, .flushed_textures = DM_GAME_TEX_FLUSH_UPLOAD, .render_condition = DM_GAME_RENDER_COND, .hold_frames = DM_GAME_FPS_HOLD, .every_tick = DM_GAME_PRESENT_DISPLAY});
    pn_hz_app_profile(&(PnAppProfile){.opmode = (int)DM_GAME_OPMODE, .perf_boost = DM_GAME_PERF_BOOST != 0, .fps_target = (int)DM_GAME_FPS_TARGET, .fps_limit = (int)DM_GAME_FPS_LIMIT, .present_display = DM_GAME_PRESENT_DISPLAY != 0, .ue_fps_cvar = DM_GAME_UE_FPS_CVAR, .fps_steps = steps, .nfps_steps = DM_GAME_NFPS_STEPS, .display_versions = versions, .ndisplay_versions = nversions});   // what the services take of it (rt-horizon/src/host_os/profile.rs)
    { void pn_companion_profile(uint64_t, int32_t); pn_companion_profile(DM_GAME_PROGRAM_ID, DM_GAME_AUDIO_CLOCK_OWN); }   // the companion and the sound's pace (rt-companion/src/profile.rs)
    pn_mem_sa_init(DM_GAME_ALLOC_BIG_ALIGN);   // StandardAllocator::Allocate (rt-memory/src/sa_align/hook.rs)
    flags_init();
    if (argc < 2) die("usage: dmhost <dir> [mod...] [-- game arguments...]");
    if (pn_env_get("DM_FIXED_TIME")) setenv("TZ", "UTC", 1);   // Time zone: nn::time::ToCalendarTime and the guest libc's localtime_r / mktime (rt-horizon/src/host_os/time.rs) both end in the host libc, so the game shows this machine's time. DM_FIXED_TIME pins it to UTC, for a replay
    struct rlimit rl; if (!getrlimit(RLIMIT_NOFILE, &rl) && rl.rlim_cur < 4096) {   // Open file limit: the soft limit starts at 256 on iOS (and in a default macOS shell), while the game's file handles, the RomFS archives, save transactions and Metal caches share it. Raise it to 4096 (as far as the hard limit allows)
        rlim_t was = rl.rlim_cur; rl.rlim_cur = rl.rlim_max < 4096 ? rl.rlim_max : 4096;
        if (setrlimit(RLIMIT_NOFILE, &rl)) LOG("open file limit %llu could not be raised", (unsigned long long)was);
    }
    crash_install();
    {   // Which build this is: the commit the packer stamped into the app (DMCommit; a run outside an app has none), the shader chain the host loads, the profile
        char cs[64] = "not recorded"; plat_build_commit(cs, sizeof cs);
        LOG("build: commit %s, shader chain %s, profile %s", cs, DMSH_CHAIN, DM_GAME_ID);
    }
    const char *race = pn_env_get("DM_TEST_KEYRACE");
    if (race && *race) {
        g_race_want = (unsigned)strtoul(race, NULL, 10);
        if (g_race_want > 512) g_race_want = 512;
        pthread_t th;
        if (pthread_create(&th, NULL, keyrace_thread, NULL)) die("DM_TEST_KEYRACE cannot start its thread");
        pthread_detach(th);
    }
    { void dm_term_install(void); dm_term_install(); }   // SIGTERM graceful exit (host_os/lifecycle.rs)
    { void crash_set_dump_hook(void (*)(void)); void svc_thread_dump(void); crash_set_dump_hook(svc_thread_dump); }   // Dump guest thread state on a crash
    { void crash_set_thread_line(int (*)(char *, size_t)); int svc_thread_crashed(char *, size_t); crash_set_thread_line(svc_thread_crashed); }   // and name the thread that crashed
    const char *names[argc + DM_GAME_NMOD]; int n = 0;
    int i = 2;
    for (; i < argc && strcmp(argv[i], "--"); i++) names[n++] = argv[i];
    if (i < argc && !strcmp(argv[i], "--")) for (i++; i < argc && g_argc < 63; i++) g_argv[g_argc++] = argv[i];
    else if (*DM_GAME_ARGS) {   // no "--" on the command line (the iOS app, the NSP script's Mac runs): the game profile's game_args, split at spaces
        char *s = strdup(DM_GAME_ARGS);
        for (char *t = strtok(s, " "); t && g_argc < 63; t = strtok(NULL, " ")) g_argv[g_argc++] = t;
        LOG("game arguments from the game profile: %s", DM_GAME_ARGS);
    }
    const char *add = pn_env_get("DM_GAME_ARGS_ADD");   // run-time arguments after those (the Android launcher's engine settings, profile key scene_arg; game_args.h)
    if (add && *add) { g_argc = game_args_add(g_argv, g_argc, 63, strdup(add)); LOG("game arguments added: %s", add); }
    static char pm[512];   // an Android pack names the modules it was made with (pack.tsv "modules"): a game whose registered builds have different module sets loads those of its dump's build
    if (!n) n = pn_hz_pack_modules(argv[1], pm, sizeof pm, names, DM_GAME_NMOD);
#ifdef DM_RUNTIME_PROFILE   // the generic host reads the profile's own module list instead of a static const initialized from the macro
    if (!n) { for (int k = 0; k < (int)DM_GAME_NMOD; k++) names[n++] = g_profile.modules[k]; }
#else
    if (!n) { static const char *def[] = DM_GAME_MODULES; for (int k = 0; k < DM_GAME_NMOD; k++) names[n++] = def[k]; }   // default module list from the game profile's modules (Mario: main sdk)
#endif
    load_modules(argv[1], names, n);
    pn_pnk_tune_init_from_env(dm_main_build());
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) pn_hz_ue_cvar_main(g_mod[i].base, g_mod[i].ue_cvar, (size_t)g_mod[i].n_ue_cvar, DM_GAME_UE_TEXTURE_POOL, pn_mem_ue_pool_target_mb(DM_GAME_UE_TEXTURE_POOL, false), plat_mem_read, dm_guest_write_prepare);   // rt-horizon ue_cvar.rs, for dm_ue_cvar_tick
    dm_cheats_init(DM_GAME_PROGRAM_ID);   // the Atmosphère cheat files for this build (rt-horizon host_os/cheats.rs): picked by first 16 hex digits of main's build ID, which the loader knows now
    dm_sdk_major();   // logs the SDK version, which SDK-dependent behaviour follows (loader.c)
    uint64_t ta = now_ns();
    probe_install();   // DM_PROBE probes (for diagnostics)
    hid_keys_init();   // DM_KEYS scripted input
    uint64_t tb = now_ns();
    stubs_report();
    if (g_flag.bootprof) LOG("① breakdown (after loading): probes / keys %.1f ms, stub report %.1f ms", (tb - ta) / 1e6, (now_ns() - tb) / 1e6);
    { void loader_hash_log(void); loader_hash_log(); }   // DM_LOADHASH=1: address-independent hash of the load result (loader.c)
    int dm_guest_as_contains(uintptr_t a), dm_map_source_overlap(uint64_t addr, uint64_t size, uint64_t *s, uint64_t *n);   // hle_svc.c
    static const PnUeHost ue_host = {plat_zone_create, plat_zone_malloc, plat_zone_memalign, plat_zone_realloc, plat_zone_free, plat_malloc_size, plat_malloc_good_size, plat_mem_region,
                                     dm_guest_as_contains, dm_map_source_overlap, guest_sym, gate_obs_present, gate_obs_set, OBS_UE_MALLOC};
    const module_t *m = g_mod, *end = g_mod + g_nmod; while (m < end && strcmp(m->name, "main")) m++;
    dm_ue_malloc_install(m == end ? NULL : &(PnUeModule){m->base, m->build_id, {m->text_end, m->ro_off, m->data_off, m->size}, m->ue_malloc_vt, m->ue_malloc_slot, m->ue_malloc_self, m->ue_malloc_self_ptr, m->ue_tls_alloc,
                         m->ue_tls_free, m->ue3_gmalloc_obj, m->ue3_gmalloc_vt, m->ue3_gmalloc_cut}, &ue_host);   // Unreal's allocator on a host malloc zone, for the builds whose constructor call is cut (crates/rt-horizon/src/ue_malloc/heap.rs)
    int nxhost_env_str(const char *, char *, size_t) __attribute__((weak));
    dm_mod_load(DM_MOD_LIBS, nxhost_env_str);   // a mod library only for a gate the loaded modules name and nothing serves (mods.rs); none in the usual run
}
static struct { int argc; char **argv; pthread_t th; _Atomic int started; } g_pre;
static void *preload_thread(void *a) { (void)a; host_preload(g_pre.argc, g_pre.argv); return NULL; }
void dm_host_preload_start(int argc, char **argv) {   // Start host loading early, once, as one of the first things in the process: its environment variables (DM_ROMFS, DM_SAVE, DM_TEMP ...) and the cwd must be set, and the arguments must be those of the later main. Without this call main loads
    if (atomic_exchange(&g_pre.started, 1)) return;
    g_pre.argc = argc; g_pre.argv = calloc((size_t)argc + 1, sizeof(char *));
    for (int i = 0; i < argc; i++) g_pre.argv[i] = strdup(argv[i]);
    pthread_attr_t a; pthread_attr_init(&a); pthread_attr_setstacksize(&a, 8 << 20);
    if (pthread_create(&g_pre.th, &a, preload_thread, NULL)) die("dm_host_preload_start: cannot start the thread");
}
int main(int argc, char **argv) {
    if (pn_env_get("DM_PRELOAD")) dm_host_preload_start(argc, argv);   // Exercise the early-start path on Mac (on iOS it is called from the App's main())
    if (atomic_load(&g_pre.started)) {
        pthread_join(g_pre.th, NULL);
        int same = argc == g_pre.argc; for (int i = 0; same && i < argc; i++) same = !strcmp(argv[i], g_pre.argv[i]);
        if (!same) die("[RED] dm_host_preload_start arguments differ from main's");
        void crash_thread_init(void); crash_thread_init();   // The signal alternate stack is per thread: loading installed it on another thread, so add it for this thread
        LOG("host loading already finished early in the background (dm_host_preload_start)");
    } else host_preload(argc, argv);
    { void dm_fps_state_apply(void); dm_fps_state_apply(); }   // frame rate and render scale into the frame step state page (loader.c): the iOS launcher sets them after the loading began
    front_run(guest_main);
    return 0;
}
