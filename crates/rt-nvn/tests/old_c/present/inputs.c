// The game: frames of all lengths, submitted, presented and acquired, in a random order that is the same in every run. The arguments: a seed, how many frames, the
// switches (NAME=value;...), the host's limit, whether there is a window, whether the frame step has a state page, the file DM_NVN_TSV writes (- for none)
int main(int argc, char **argv) {
    if (argc < 8) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; int frames = atoi(argv[2]); static char all[512];
    snprintf(all, sizeof all, "%s%s%s", argv[3], strcmp(argv[7], "-") ? ";DM_NVN_TSV=" : "", strcmp(argv[7], "-") ? argv[7] : ""); switches = all;
    limit = atoi(argv[4]); window = atoi(argv[5]); counting = pn_env_get("DM_NVN_TSV_CALLS") ? atoi(pn_env_get("DM_NVN_TSV_CALLS")) : pn_env_get("DM_NVN_TSV") != NULL; detclock = pn_env_get("DM_DETCLOCK") != NULL; if (pn_env_get("DM_NVN_PROF")) nvn_real[0] = nvn_real;
#ifdef NEW
    rust_switches(switches); PnNvnProfile profile = {.hold_frames = true}; pn_nvn_profile(&profile);
#endif
   
    static _Alignas(8) uint32_t page[64]; if (atoi(argv[6])) { dm_fps_state = (uint8_t *)page; float rate = 60; memcpy(page, &rate, 4); }
    static NVNtexture textures[3]; NVNtexture *const chain[3] = {&textures[0], &textures[1], &textures[2]};
    for (int i = 0; i < 3; i++) { tex_t *t = (tex_t *)&textures[i]; t->d.width = 1920; t->d.height = 1080; t->d.format = 0x25; }
    NVNwindowBuilder b; memset(&b, 0, sizeof b); h_nvnWindowBuilderSetDefaults(&b); h_nvnWindowBuilderSetTextures(&b, 3, chain); NVNwindow w; h_nvnWindowInitialize(&w, &b); NVNqueue q; memset(&q, 0, sizeof q);
    int slow = 0;
    for (int f = 1; f <= frames; f++) {
        int idx = 0; NVNsync s; late = below(9) ? below(80000) : below(3000000); h_nvnWindowAcquireTexture(&w, below(6) ? &s : NULL, &idx); num((uint64_t)idx);
        if (below(400) == 0) slow = (int)below(120);
        uint64_t work = slow > 0 ? 24000000 + below(14000000) : below(40) ? 6000000 + below(7000000) : below(70000000); slow--;
        clock_now += work; cpu_now += below(work + 1);
        for (int i = 1 + (int)below(3); i > 0; i--) { uint64_t h[3] = {8, 16, 24}; h_nvnQueueSubmitCommands(&q, 1 + (int)below(3), (const NVNcommandHandle *)h); }
        uint64_t *c = (uint64_t *)&made; for (size_t i = 0; i < sizeof made / 8; i++) c[i] += below(3) ? below(40) : below(900000);
        atomic_fetch_add(&g_sync_ns, below(2000000)); for (int i = 0; i < TOUCHED; i++) { atomic_fetch_add(COUNT(i), below(3) ? 0 : below(50)); atomic_fetch_add(TICKS(i), below(300000)); }
        usage.ru_utime.tv_sec += below(2); usage.ru_utime.tv_usec = (long)below(1000000); usage.ru_stime.tv_usec = (long)below(1000000); usage.ru_majflt += (long)below(4); usage.ru_minflt += (long)below(200);
        gpu_ms[(unsigned)f % 64] = below(25) ? (double)below(16000) / 1000 : below(4) ? 17 + (double)below(30000) / 1000 : -1;
        presented[(tickets + 1) % 64] = below(60) ? clock_now + below(500000) + 17000000 : below(2);
        if (below(700) == 0) thermal = (int)below(4);
        if (below(900) == 0) movie = !movie;
        if (below(300) == 0) footprint = below(5) ? (int64_t)below(2000) << 20 : -1;
        if (below(250) == 0) h_nvnWindowSetPresentInterval(&w, 1 + (int)below(3));
        if (below(800) == 0) page[9] = (uint32_t)below(3);
        if (below(1200) == 0) limit_step = (int)below(4) * 10 + (below(3) ? 0 : 30);
        if (limit_step == 10 || limit_step == 40 || limit_step == 50) limit_step = 0;
        if (below(700) == 0) { static const int rates[] = {0, 15, 20, 30, 40, 45, 60, 120}; target = rates[below(8)]; target_number += (int)below(3); engine = (int)below(2); engine_floor = (int)below(2); float rate = target; if (below(2)) memcpy(page, &rate, 4); }
        if (below(1100) == 0) hold60 = !hold60;
        if (below(2500) == 0 || page[15]) page[15] = below(150) != 0;
        if (!page[9]) page[12] += page[8];   // the stubs count the host's steps
        if (below(1500) == 0) { h_nvnWindowInitialize(&w, &b); idx = 0; }
        float rate; memcpy(&rate, page, 4);   // (the old C keeps a frame's start while no frame step takes it, today's does not)
        if (!dm_fps_state || page[15] == 1 || rate <= 0) g_fs_start = g_fs_wait = 0;
        h_nvnQueuePresentTexture(&q, &w, below(300) ? idx : 7);
        num(nvn_game_fps()); num((uint64_t)dm_thermal_capped()); num(page[8]); num(page[1]); num(dm_nvn_frame_count()); num(clock_now); num(dm_nvn_sub_cpu_ns());
        if (f % 1000 == 0) printf("%d %016llx\n", f, (unsigned long long)sum);
    }
    if (strcmp(argv[7], "-")) {   // what the TSV has
        if (g_tsv_flush()) return 1;
        FILE *in = fopen(argv[7], "rb"); if (!in) return 1; uint64_t h = 0xcbf29ce484222325ull, lines = 0; int ch; while ((ch = fgetc(in)) != EOF) { h = (h ^ (uint64_t)ch) * 0x100000001b3ull; lines += ch == '\n'; }
        fclose(in); printf("tsv: %llu lines, %016llx\n", (unsigned long long)lines, (unsigned long long)h);
    }
    printf("sum %016llx\n", (unsigned long long)sum); return 0;
}
