// Every item, for every SDK, both consoles, with and without constants of the sdk's own, the game's own shader compiler and DM_NVN_API
// The argument: which DM_NVN_API
int main(int argc, char **argv) {
    if (argc < 2) return 1;
    int a = atoi(argv[1]);
    static const int codes[][3] = {{0, 0, 0}, {0, 9, 9}, {1, 1, 9}, {1, 1, 16}, {1, 1, 17}, {1, 2, 0}, {1, 0, 99}};
    static const char *const apis[] = {NULL, "55.16", "7", "x"};
    static const unsigned far[] = {0x1000, 0x7fffffff, 0x80000000u, 0xffffffffu};
#ifdef NEW
    rust_switch("DM_NVN_API", apis[a]);
#endif
    for (ounce = 0; ounce < 2; ounce++) for (sdk_items = 0; sdk_items < 2; sdk_items++) for (sdk = 0; sdk <= 22; sdk++) for (int c = 0; c < 7; c++) {
        if (c && a) continue;
        memcpy(code, codes[c], sizeof code); api = apis[a];
        fprintf(stderr, "%s, SDK %d, own items %d, GPU code %d %d.%d, DM_NVN_API %s\n", ounce ? "Switch 2" : "Switch", sdk, sdk_items, code[0], code[1], code[2], api ? api : "-");
        for (unsigned i = 0; i < 0x140 + 4; i++) {
            int v = -77; h_nvnDeviceGetInteger(NULL, (NVNdeviceInfo)(i < 0x140 ? i : far[i - 0x140]), &v); num((uint64_t)v);
            if (sdk == 16 && !c && !a && !sdk_items && i < 0x140) printf("%d%s", v, i % 16 == 15 ? "\n" : " ");
        }
        printf("%016llx\n", (unsigned long long)sum);
    }
    return 0;
}
