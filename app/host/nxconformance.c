// nxconformance: standalone graphics/HAL conformance runner on the phone, run from adb shell with libnxhost.so beside it.
// Everything is in the host library (engine/gfx/vk_android/vka_conformance.c, nxhost_vk_conformance); this is only its entry point.
#include <string.h>
struct ANativeWindow;
int nxhost_vk_conformance(struct ANativeWindow *w, const char *filter, const char *json_out);
int main(int argc, char **argv) {
    const char *filter = 0, *out = 0;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--filter") && i + 1 < argc) filter = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out = argv[++i];
        else if (!filter && argv[i][0] != '-') filter = argv[i];
    }
    return nxhost_vk_conformance(0, filter, out);
}
