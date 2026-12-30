// Host front end (Android: crates/rt-host/src/front_android.rs).
#pragma once
#include <stdlib.h>
#include "../include/pn_rt_env.h"
// Metal reads HUD switches when the first device is made. Called before host preload and again after the launcher applies its settings; explicit environment values win.
static inline void front_hud_env(void) {
    const char *e = pn_env_get("DM_METAL_HUD");
    if (!e || !atoi(e)) return;
    setenv("MTL_HUD_ENABLED", "1", 0);
    // Spatial scaling has no temporal exposure: showing that HUD metric makes the MetalFX rows flicker.
    setenv("MTL_HUD_HIDE_METALFX_METRICS", "1", 0);
}
// Run the guest: with a window the guest runs on its own thread and the main thread belongs to the system UI; without a window it runs directly on the current thread.
void front_run(void (*guest)(void));
#include <stdint.h>
// Text input box (for the software keyboard swkbd): the main thread shows a native input box and the calling thread blocks until the user confirms / cancels.
// All text is UTF-8; max_chars is the maximum character count (0 = unlimited, only a hint for the front end; truncation is done uniformly by the caller host_os/swkbd.rs in UTF-16 units).
// Confirm returns 1 and writes the result into out (including the terminating 0); cancel returns 0;
// with no input box (the launcher's callback is not set) nothing is shown and -1 is returned.
int front_text_input(const char *title, const char *sub, const char *guide, const char *initial, int max_chars, char *out, int out_cap);
// User selector (nn::account::ShowUserSelector, host_os/account.rs): the front end shows the n users' names (UTF-8), offered[i] = whether user i may be picked (the game leaves
// some out), def = the preselected user; the calling thread blocks until one is picked. The picked index, -1 for a cancel, -2 when the front end has no picker (the host
// then takes the preselected user). Android: the launcher's picker (front_android.rs); elsewhere a weak default returns -2
int front_user_select(const char *const *names, const int *offered, int n, int def);
// Controller applet (nn::hid::ShowControllerSupport, hle_hid.c): the front end shows the join screen for the game's argument (pn_horizon.h: PnJoinArg) and the calling thread
// blocks until it ends; the joined controllers are then the game's players (dm_pad_players). 1 OK with *count players, 0 canceled, -2 when the front end has no join screen
// (the host then answers at once with the controllers already connected). Android: the launcher's screen (front_android.rs); elsewhere a weak default returns -2
int front_controller_support(const void *arg, int *count);   // arg: a const PnJoinArg *

// Early start of host loading (main.c): reading the NSO / relocation / forced takeover / prefetch start are moved to a background thread, in parallel with the front end (UIKit launch chain, Metal view);
// the dm_main / main called afterwards waits for it to finish. For call timing and preconditions see the comments in main.c (set DM_ROMFS and the other environment variables and the cwd first; arguments identical item by item to those of the later main).
void dm_host_preload_start(int argc, char **argv);

// Touchscreen (implemented by the host's host_os/touch.rs; called by the iOS / Mac front end): whenever the set of touch points changes (down / move / up / cancel) the whole set is pushed once; n = 0 = all lifted.
// id = finger slot number 0–15 (the lowest free slot on down, unchanged until up; used directly as finger_id); x / y = normalized coordinates [0,1) on the output frame, origin at top left.
// The host converts to the panel coordinates the game reads, 1280x720 (x·1280, y·720), and latches short taps (a down and up between two reads is reported at least once). May be called from any thread.
typedef struct { uint32_t id; float x, y; } dm_touch;
void dm_touch_set(const dm_touch *t, int n);
void dm_touch_script(const dm_touch *t, int n);   // scripted touches (DM_KEYS, DM_CTL; hle_hid.c): as dm_touch_set, but never recorded by DM_REC

// Save not written (called by the host's hle_fs.c, whose weak implementation tells the launcher through nxhost_save_failed_callback: crates/rt-horizon save_notice.rs).
// Timing: when a save write fails (disk full etc.) within one of the game's save transactions (between two Commits), so that this Commit is refused and the previously committed save is unchanged, it is called once per refused Commit, and at a mount whose save cannot be written this session and every Commit of that save (then with -err);
// the next transaction that succeeds commits as usual, and the front end need not do any recovery. err = the first failing errno (ENOSPC = 28 means out of space). Called on the game thread; the front end switches to the main thread itself and must not block
void front_save_failed(int err);
