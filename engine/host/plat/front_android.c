// Front end on Android (front.h). The guest runs on the calling thread; the window does not pass through here: the launcher hands its Surface to the NVN → Vulkan replay
// with nxhost_set_window (engine/gfx/vk_android). Text input goes to the launcher's input box (nxhost_text_input_callback). nxhost_main takes the same arguments as dmhost on the Mac.
// PEANUTS: The front end prepares cold Vulkan pipelines before entering the guest.
#include "../dm.h"
#include "../front.h"
#include "../android/input_android.h"
#include "../../gfx/vk_android/vk_android.h"   // PEANUTS: prepare cold pipelines before guest entry
#include <malloc.h>
#include <stdatomic.h>
void front_run(void (*guest)(void)) {
    vka_pso_prepare_launch();   // PEANUTS: startup waits for the cold pipeline build when a seed ships
    LOG("front end: the guest runs on this thread; presents go to the launcher's window (nxhost_set_window)");
    guest();
}
void *front_metal_layer(void) { return NULL; }
int front_screen_max_fps(void) { return 0; }
int front_screen_variable_refresh(void) { return 0; }
void front_screen_match(int fps) { (void)fps; }
void front_progress(const char *title, long done, long total) { (void)done; (void)total; if (title) { static _Atomic int once; if (!atomic_exchange(&once, 1)) LOG("[RED] front end: no progress screen on Android yet (%s)", title); } }
// Software keyboard input box (front.h): the launcher's dialog over the game (input_android.c, GameActivity's TextInput); the calling guest thread waits for it.
// Without the launcher's callback: -1, the caller's no-window path (cancel)
extern int g_swkbd_min_chars;   // hle_swkbd.c: this input's minimum length from ShowKeyboardArg (the applet keeps OK disabled until the text is long enough)
int front_text_input(const char *title, const char *sub, const char *guide, const char *initial, int max_chars, char *out, int out_cap) {
    return android_text_input(title, sub, guide, initial, max_chars, g_swkbd_min_chars > 0 ? g_swkbd_min_chars : 0, out, out_cap);
}
// User selector (front.h): the launcher's picker over the game (input_android.c, GameActivity's UserPicker); -2 without its callback (the host takes the preselected user)
int front_user_select(const char *const *names, const int *offered, int n, int def) { return android_user_select(names, offered, n, def); }
// Controller applet (front.h): the launcher's join screen over the game (input_android.c, GameActivity's CtrlScreen); -2 without its callback (the host answers at once)
int front_controller_support(const void *arg, int *count) { return android_controller_support(arg, count); }
int main(int argc, char **argv);
// The launcher (app) calls this on a thread of its own with an 8 MB stack, which is not attached to ART. Heap pointer tagging goes off first: Bionic's malloc hands
// out pointers with a tag in the top byte (0xb4) since Android 11, and the host gives malloc'd blocks to the guest (its TLS and thread-local region, the libc passthrough),
// whose code may compare or mask pointers as Horizon's untagged ones. The manifest says the same (allowNativeHeapPointerTagging), this covers a launcher without it
__attribute__((visibility("default"))) int nxhost_main(int argc, char **argv) {
    if (!mallopt(M_BIONIC_SET_HEAP_TAGGING_LEVEL, M_HEAP_TAGGING_LEVEL_NONE)) LOG("[RED] heap pointer tagging could not be turned off: guest code sees tagged pointers");
    return main(argc, argv);
}
// Environment lookup for standalone tools linked against libnxhost (app/host/nxconformance.c): the rt-config snapshot when librt_config is linked, getenv otherwise
__attribute__((visibility("default"))) const char *nxhost_env_get(const char *key) { return pn_env_get(key); }
