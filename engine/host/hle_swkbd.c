// swkbd software keyboard (system applet) → host native input box. MakePreset / SetInitialTextUtf8 / GetRequired*Size are left to run as is in the SDK,
// here we only read the ShowKeyboardArg they write and write back String per the output convention of the real swkbd applet.
// The argument's layout, its texts and the String written back are Rust's (pn_hz_swkbd_*, crates/rt-horizon/src/swkbd.rs), and so is
// what the inline keyboard's calls leave for its Calc (pn_hz_ikb_*, inline_keyboard.rs); here are the input box, the game's callbacks, the inline keyboard's lock and setters, and the log. CloseResult == 0 (OK) → Result 0, otherwise (cancel) → 0x29F (ShowKeyboard's wrap-up, 0x3a6acc of the sdk image the host was first written against).
// A game that sets isUseUtf8 = 1 after MakePreset reads the result back as a C string; UTF-16 output is supported as well per the original convention.
// No window and DM_KBD unset: return as cancel (no popup, no hang). DM_KBD="text": no popup, return that text directly as OK (windowless testing / lockstep comparison).
#include "hle.h"
#include "../include/pn_rt_env.h"
#include "../include/pn_horizon.h"
#include <stddef.h>
#include <unistd.h>
#include "front.h"

#define SWKBD_RESULT_CANCELED 0x29Fu   // swkbd module 159 / description 1: the constant the SDK returns when CloseResult != 0

PnSwkbdLayout g_swkbd_layout = {0x4d0, -1, -1, -1, -1};   // t_swkbd.c declares the same; until the SDK's own is read
// Reads the layout off the setters' code (NULL = the SDK has no such function)
void swkbd_layout_read(const uint32_t *init_utf8, const uint32_t *tc_cb, const uint32_t *tc_cb_ud) { g_swkbd_layout = pn_hz_swkbd_layout(init_utf8, tc_cb, tc_cb_ud); }

// Core (called directly by unit tests): decode the display parameters from arg, get the user text through input (returns 1 OK / 0 cancel / -1 no window), write back out per the arg convention
// The game's offline character name rule (original image, judged byte by byte): 2–15 bytes, first and last must be a "letter", '-' and '_' at most one in total, the rest must be letters. The original game only accepts ASCII letters;
// hle_charname.c also lets bytes ≥0x80 through (Chinese names), so the rule becomes: English letters or Chinese characters, at most 15 UTF-8 bytes in total (3 bytes per Chinese character, at most 5).
// While the naming panel is open the front end blocks on the spot by this rule and writes the rule in the dialog. diag.c maintains this flag from UI messages.
int g_swkbd_name_panel;
int g_swkbd_min_chars = -1;     // ≥0 = this input needs at least that many characters (ShowKeyboardArg's minimum length; the applet keeps OK disabled until the text is long enough, so the front end's box keeps itself up until then)
int g_swkbd_numeric_max = -1;   // ≥0 = this input is a quantity box, value = upper limit (set by dm_textinput.c, read by the front end input box, set back to -1 after use)
int (*g_swkbd_unfilter)(void);   // registered by the host (dm_charname_unfilter in hle_charname.c; NULL in unit tests): keyboard requests from the naming panel bypass the game's ASCII typing filter
typedef int (*swkbd_input_fn)(const char *title, const char *sub, const char *guide, const char *initial, int max_chars, char *out, int out_cap);
// The text check (SetTextCheckCallback). On hardware, when the player presses OK, the applet sends the text to the application, and the SDK's ShowKeyboard calls the game's callback
// while the keyboard stays up (SDK 18.3.5 GetInteractiveOutStorageCallback, sdk+0x3e2740): the text in the String the game gave ShowKeyboard, its +8 set to the text's size for
// the call; the callback writes a dialog text into the text check work buffer and returns 0 (accepted), 1 (show the dialog, the player edits again) or 2 (ask the player to
// confirm); the applet closes only after an accepted text. STORY OF SEASONS: Grand Bazaar decides the name in its callback: the host never called it, and every name was refused
// ("That name cannot be used", issue 292). Here the callback gets a dialog buffer of the host's
typedef uint32_t (*swkbd_tc_fn)(void *dialog, uint64_t *dialog_len, void *text);
typedef uint32_t (*swkbd_tc_ud_fn)(void *dialog, uint64_t *dialog_len, void *text, void *user);
static uint32_t swkbd_text_check(void *out, const uint8_t *arg, char *msg, size_t msg_cap) {
    const PnSwkbdLayout *l = &g_swkbd_layout;
    void *cb = NULL, *cb_ud = NULL, *ud = NULL;
    if (l->tc_flag < 0 || !arg[l->tc_flag]) return 0;
    if (l->tc_cb_ud >= 0) { memcpy(&cb_ud, arg + l->tc_cb_ud, 8); memcpy(&ud, arg + l->tc_ud, 8); }
    if (l->tc_cb >= 0) memcpy(&cb, arg + l->tc_cb, 8);
    if (!cb && !cb_ud) return 0;
    static _Alignas(8) uint8_t dialog[PN_SWKBD_TEXT + 4];   // one keyboard at a time (the applet is modal)
    memset(dialog, 0, sizeof dialog); uint64_t dlen = 0;
    uint64_t cap; memcpy(&cap, (uint8_t *)out + 8, 8);
    uint64_t size = cap < PN_SWKBD_TEXT ? cap : PN_SWKBD_TEXT;   // the applet sends its whole text buffer (GetRequiredStringBufferSize, 0x7D4 bytes)
    memcpy((uint8_t *)out + 8, &size, 8);
    uint32_t res = cb_ud ? ((swkbd_tc_ud_fn)cb_ud)(dialog, &dlen, out, ud) : ((swkbd_tc_fn)cb)(dialog, &dlen, out);   // guest code, on the thread that called ShowKeyboard (as on hardware)
    memcpy((uint8_t *)out + 8, &cap, 8);
    if (!res) LOG("swkbd: the game's text check accepted the text");
    pn_hz_swkbd_dialog(arg, dialog, msg, msg_cap);
    return res;
}

Result swkbd_show(void *out, const void *arg_, swkbd_input_fn input) {
    const uint8_t *arg = arg_;
    static PnSwkbdRequest q;   // off the guest stack (a game thread's can be 8 KB), as text and msg: the game's text check runs on that stack while swkbd_show is in its frame. One keyboard at a time (the applet is modal)
    static char text[1002 * 3 + 1], msg[PN_SWKBD_TEXT / 2 * 3 + 1];
    pn_hz_swkbd_request(arg, g_swkbd_layout, &q);
    int32_t maxlen = q.max, minlen = q.min;

    const char *script = pn_env_get("DM_KBD");
    // The guest clock keeps running while the keyboard is up, as on the Switch: the applet blocks the calling thread and the game's other threads go on in real time. d2r-mobile froze it here
    // (monsters should not attack while the player typed), which left the threads that wait on the clock spinning: Octopath Traveler 0's sound stuttered and the input box lagged on an iPhone
    // (5,035 wakeups a second while the box was up, about 1,800 otherwise; 7,936 on the Mac with the box held 8 s). The iOS input box froze it a second time around its own wait (front_ios.m),
    // which kept the stutter until that went too. The inline keyboard below still freezes it: there the host's input box blocks a game that on hardware keeps running and steps by real time (Monster Hunter Rise)
    // Test switch DM_TEST_SWKBD_HOLD_MS=<ms> (with DM_KBD): the keyboard stays up that long before DM_KBD's text is returned, the way a player types into the input box (for reproducing on the Mac what the game's other threads do meanwhile)
    static int hold = -1; if (hold < 0) { const char *h = pn_env_get("DM_TEST_SWKBD_HOLD_MS"); hold = h ? atoi(h) : 0; }
    if (script && hold > 0) usleep((useconds_t)hold * 1000);
    // the box comes back while the game's text check refuses the text
    const char *shown_sub = q.sub;
    for (;;) {
        int r = script ? (snprintf(text, sizeof text, "%s", script), 1) : (g_swkbd_min_chars = minlen > 0 ? minlen : -1, input(q.title, shown_sub, q.guide, q.initial, maxlen > 0 ? maxlen : 0, text, sizeof text));
        g_swkbd_min_chars = -1;     // the minimum length applies to this one time only
        LOG("swkbd: title '%s' initial '%s' limit %d min %d → %s%s%s", q.title, q.initial, maxlen, minlen,
            r > 0 ? "OK '" : r == 0 ? "cancel" : "no window, treated as cancel", r > 0 ? text : "", r > 0 ? "'" : "");
        if (r <= 0) { g_swkbd_numeric_max = -1; return SWKBD_RESULT_CANCELED; }
        pn_hz_swkbd_put(out, arg, maxlen, text);
        uint32_t tc = swkbd_text_check(out, arg, msg, sizeof msg);
        if (tc == 0) break;
        if (tc == 2) { LOG("swkbd: the game's text check asks to confirm '%s' (\"%s\"): taken as confirmed", text, msg); break; }
        LOG("swkbd: the game's text check refused '%s' (result %u): \"%s\"%s", text, tc, msg, script ? "; DM_KBD cannot type another, treated as cancel" : ", asking again");
        if (script) { g_swkbd_numeric_max = -1; return SWKBD_RESULT_CANCELED; }
        snprintf(q.initial, sizeof q.initial, "%s", text);   // as on hardware: the keyboard stays up with the text, the game's message over it
        shown_sub = msg[0] ? msg : q.sub;
    }

    g_swkbd_numeric_max = -1;   // the numeric box mark applies to this one time only (set by dm_textinput.c before bringing up the keyboard)
    if (g_swkbd_name_panel && g_swkbd_unfilter && g_swkbd_unfilter()) LOG("swkbd: naming panel -- turned off the game's ASCII input filter on the returned string (Chinese names allowed, see hle_charname.c)");
    { const char *lag = pn_env_get("DM_TEST_SWKBD_LAG_MS"); if (lag) usleep((useconds_t)atoi(lag) * 1000); }   // test: slow down "keyboard handed back → the game's thread gets the result" to verify that auto-accept does not jump the gun   // front end path cleanup (dm_cursor.c): auto-accept after the name is typed on the naming page
    return RES_OK;
}

// the layout of the SDK the game ships (swkbd_layout_read); the setters run in the SDK as they are, so their code is the SDK's
static void swkbd_layout_from_sdk(void) {
    const uint32_t *init = guest_sym("_ZN2nn5swkbd18SetInitialTextUtf8EPNS0_15ShowKeyboardArgEPKc");
    if (!init) init = guest_sym("_ZN2nn5swkbd14SetInitialTextEPNS0_15ShowKeyboardArgEPKDs");
    swkbd_layout_read(init, guest_sym("_ZN2nn5swkbd20SetTextCheckCallbackEPNS0_15ShowKeyboardArgEPFNS0_15TextCheckResultEPvPmPNS0_6StringEE"),
                      guest_sym("_ZN2nn5swkbd20SetTextCheckCallbackEPNS0_15ShowKeyboardArgEPFNS0_15TextCheckResultEPvPmRKNS0_6StringES4_ES4_"));
    const PnSwkbdLayout *l = &g_swkbd_layout;
    LOG("swkbd: ShowKeyboardArg work buffer at +%#x%s; text check %s (flag +%#x, callback +%#x, with user data +%#x / +%#x)", l->work, init ? "" : " (no SetInitialText in the SDK: the default)",
        l->tc_flag >= 0 ? "called" : "not found in the SDK", l->tc_flag, l->tc_cb, l->tc_cb_ud, l->tc_ud);
}

HLE_FORCE_BIG("_ZN2nn5swkbd12ShowKeyboardEPNS0_6StringERKNS0_15ShowKeyboardArgE", "software keyboard applet → host native input box (DM_KBD gives the text directly)",
          Result, h_swkbd_Show, void *out, const void *arg) {   // big stack (DM_APPLET logs, #1336)
    DM_APPLET("software keyboard");
    static pthread_once_t once = PTHREAD_ONCE_INIT;   // the SDK's layout
    pthread_once(&once, swkbd_layout_from_sdk);
    return swkbd_show(out, arg, front_text_input);
}

// ---------- InlineKeyboard (Super Mario 3D World + Bowser's Fury) ----------
// On hardware Initialize starts a resident keyboard applet (swkbd::detail::InlineKeyboardImpl::Launch -> applet::CreateLibraryApplet); after that Calc collects its results every frame and calls the callbacks the game registered,
// Appear / Disappear / SetInputText / SetCursorPos send requests through applet storage, and GetImage takes the keyboard picture from shared memory. The host has no applet proxy: entering the save select after the character select, Initialize crashed on a null pointer in CreateLibraryApplet.
// Every entry that touches the applet is taken over here. Appear arms one request; the next Calc (on hardware the callbacks are called from Calc too) asks for the text the way ShowKeyboard does
// (DM_KBD, else the front end's input box) and hands it to the game's changed-string and enter callbacks, or calls its cancel callback (no callbacks, no input box, or the player cancelled).
// No picture (GetImage reports none). Monster Hunter Rise names the hunter, the Palico and the Palamute through it; with every Appear counted as a cancel the name box stayed empty for good
// The constructor, GetRequiredWorkBufferSize / GetImageMemoryRequirement / GetRequiredStringBufferSize and InputText::Set are pure computations and keep running in the SDK
// fin_init / released: callbacks the applet makes from Calc once Initialize / UnsetUserWordInfo have finished (Monster Hunter Rise, SDK 11); the host makes them on the next Calc
// The callbacks' arguments, the four keyboards' states and what Calc does with them: crates/rt-horizon/src/inline_keyboard.rs. AppearArg: textMaxLength at +0x20 (as libnx's SwkbdAppearArg)
static PnIkb g_ikb[PN_IKB_MAX];
static pthread_mutex_t g_ikb_mu = PTHREAD_MUTEX_INITIALIZER;
static int ikb_slot(const void *kb) { return pn_hz_ikb_place(g_ikb, kb); }   // the caller holds the lock
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard10InitializeEPv", "inline keyboard: no applet started (the host has no applet proxy), reports success", unsigned, h_ikb_Init, void *kb, void *work) {
    (void)work; pthread_mutex_lock(&g_ikb_mu); int i = pn_hz_ikb_initialize(g_ikb, kb); pthread_mutex_unlock(&g_ikb_mu);
    LOG("swkbd: inline keyboard Initialize %p (the host starts no applet; Appear asks for the text the way ShowKeyboard does)%s", kb, i < 0 ? "[RED] registration table full" : "");
    return 1;
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard8FinalizeEv", "inline keyboard: no applet started, nothing to close", void, h_ikb_Fin, void *kb) {
    pthread_mutex_lock(&g_ikb_mu); pn_hz_ikb_finalize(g_ikb, kb); pthread_mutex_unlock(&g_ikb_mu);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboardD1Ev", "inline keyboard destructor: no applet started, only clears the registration", void, h_ikb_Dtor, void *kb) { h_ikb_Fin(kb); }
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard24SetDecidedCancelCallbackEPFvvE", "inline keyboard: records the cancel callback", void, h_ikb_SetCancel, void *kb, PnIkbCall fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].cancel = fn; pthread_mutex_unlock(&g_ikb_mu);
}
#define IKB_IGNORE_CB(mangled, cname) \
    HLE_FORCE(mangled, "inline keyboard: callbacks are recorded, never called (the keyboard never confirms / edits text / moves the cursor)", void, cname, void *kb, void *fn) { (void)kb; (void)fn; }
IKB_IGNORE_CB("_ZN2nn5swkbd14InlineKeyboard22SetMovedCursorCallbackEPFvPKNS0_14MovedCursorArgEE", h_ikb_SetMoved)
// UTF-8 inline keyboard callback setters
IKB_IGNORE_CB("_ZN2nn5swkbd14InlineKeyboard26SetMovedCursorCallbackUtf8EPFvPKNS0_18MovedCursorArgUtf8EE", h_ikb_SetMovedU8)
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard23SetDecidedEnterCallbackEPFvPKNS0_15DecidedEnterArgEE", "inline keyboard: records the enter callback", void, h_ikb_SetEnter, void *kb, PnIkbTextCall fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].enter = fn; pthread_mutex_unlock(&g_ikb_mu);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard24SetChangedStringCallbackEPFvPKNS0_16ChangedStringArgEE", "inline keyboard: records the changed-string callback", void, h_ikb_SetChanged, void *kb, PnIkbTextCall fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].changed = fn; pthread_mutex_unlock(&g_ikb_mu);
}
// UTF-8 enter / changed-string callback setters
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard27SetDecidedEnterCallbackUtf8EPFvPKNS0_19DecidedEnterArgUtf8EE", "inline keyboard: records the UTF-8 enter callback", void, h_ikb_SetEnterU8, void *kb, PnIkbTextUtf8Call fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].enter_u8 = fn; pthread_mutex_unlock(&g_ikb_mu);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard28SetChangedStringCallbackUtf8EPFvPKNS0_20ChangedStringArgUtf8EE", "inline keyboard: records the UTF-8 changed-string callback", void, h_ikb_SetChangedU8, void *kb, PnIkbTextUtf8Call fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].changed_u8 = fn; pthread_mutex_unlock(&g_ikb_mu);
}

HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard27SetFinishedKeyboardCallbackEPFvvE", "inline keyboard: records the finished callback, called on the next Calc after Disappear", void, h_ikb_SetFinished, void *kb, PnIkbCall fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].finished = fn; pthread_mutex_unlock(&g_ikb_mu);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard6AppearERKNS0_9AppearArgE", "inline keyboard appears: the next Calc asks for the text (DM_KBD or the front end's input box)", void, h_ikb_Appear, void *kb, const void *arg) {
    int32_t max = 0; if (arg) memcpy(&max, (const uint8_t *)arg + 0x20, 4);
    // optional per-game Appear->Calc delay (DM_SWKBD_INLINE_DELAY overrides); pn_hz_ikb_appear keeps it to 2 to 120 ticks
    int delay = 1;
#ifdef DM_GAME_IKB_APPEAR_DELAY
    if (DM_GAME_IKB_APPEAR_DELAY > 1) delay = DM_GAME_IKB_APPEAR_DELAY;
#endif
    const char *env_delay = pn_env_get("DM_SWKBD_INLINE_DELAY");
    if (env_delay && *env_delay) delay = atoi(env_delay);
    pthread_mutex_lock(&g_ikb_mu); pn_hz_ikb_appear(g_ikb, kb, max, delay); pthread_mutex_unlock(&g_ikb_mu);
    LOG("swkbd: inline keyboard Appear %p (at most %d characters) → text asked for in %d tick(s), 2 at least", kb, max, delay);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard9DisappearEv", "inline keyboard hidden: the finished callback follows on the next Calc", void, h_ikb_Disappear, void *kb) {
    pthread_mutex_lock(&g_ikb_mu); pn_hz_ikb_disappear(g_ikb, kb); pthread_mutex_unlock(&g_ikb_mu);
}
static void ikb_tell(const PnIkbCalc *c, const char *text, int decided) {   // a text for the game's changed-string callback and, once decided, its enter callback
    static PnIkbText a; static PnIkbTextUtf8 a8;   // one keyboard request at a time; static keeps 3 KB off the guest stack
    pn_hz_ikb_text(text, c->max_len, &a, &a8);
    if (c->utf8) {
        if (c->changed_u8) c->changed_u8(&a8);
        if (decided && c->enter_u8) c->enter_u8(&a8);
    } else {
        if (c->changed) c->changed(&a);
        if (decided && c->enter) c->enter(&a);
    }
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard4CalcEv", "inline keyboard per-frame update: a pending Appear gets the text and the game's callbacks; returns the keyboard state", int, h_ikb_Calc, void *kb) {
    PnIkbCalc c;
    pthread_mutex_lock(&g_ikb_mu); pn_hz_ikb_calc(g_ikb, kb, &c); pthread_mutex_unlock(&g_ikb_mu);
    if (c.fin_init) c.fin_init();   // guest code, called on the guest thread that called Calc (as on hardware)
    if (c.released) c.released();
    if (c.finished) c.finished();
    if (c.answer) ikb_tell(&c, c.start, 0);
    if (!c.ask) {
        pthread_mutex_lock(&g_ikb_mu); int state = pn_hz_ikb_state(g_ikb, kb); pthread_mutex_unlock(&g_ikb_mu);
        return state;
    }
    char text[502 * 3 + 1]; int r = 0;
    if (c.takes_text) {   // PEANUTS: accept UTF-8 enter callback; as swkbd_show, DM_KBD answers without a box and the guest clock stands still while the box is up
        const char *script = pn_env_get("DM_KBD");
        if (script) { snprintf(text, sizeof text, "%s", script); r = 1; }
        else { guest_clock_freeze_for(2, 1); r = front_text_input("", "", "", c.start, c.max_len, text, sizeof text); guest_clock_freeze_for(2, 0); }
    }
    LOG("swkbd: inline keyboard %p → %s%s%s", kb, r > 0 ? "OK '" : c.takes_text ? "cancel" : "no enter callback, cancel", r > 0 ? text : "", r > 0 ? "'" : "");
    pthread_mutex_lock(&g_ikb_mu); pn_hz_ikb_closed(g_ikb, kb); pthread_mutex_unlock(&g_ikb_mu);   // the keyboard closes once the text is decided or cancelled
    if (r <= 0) { if (c.cancel) c.cancel(); return 1; }
    ikb_tell(&c, text, 1);
    return 1;
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard29SetFinishedInitializeCallbackEPFvvE", "inline keyboard: records the finished-initialize callback, called on the next Calc after Initialize", void, h_ikb_SetFinInit, void *kb, PnIkbCall fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].fin_init = fn; pthread_mutex_unlock(&g_ikb_mu);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard31SetReleasedUserWordInfoCallbackEPFvvE", "inline keyboard: records the released-user-words callback, called on the next Calc after UnsetUserWordInfo", void, h_ikb_SetReleased, void *kb, PnIkbCall fn) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].released = fn; pthread_mutex_unlock(&g_ikb_mu);
}
// track whether user words were actually set (gated behind opt-in ikb_word_guard)
#ifndef DM_GAME_IKB_WORD_GUARD
#define DM_GAME_IKB_WORD_GUARD 0
#endif
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard15SetUserWordInfoERKNS0_12UserWordInfoE", "inline keyboard user words (sent through applet storage): tracks active registration, keeps none", Result, h_ikb_SetWords, void *kb, const void *info) {
    const void *words = NULL; int32_t count = 0;
    if (info) { memcpy(&words, (const uint8_t *)info + 0x08, 8); memcpy(&count, (const uint8_t *)info + 0x10, 4); }
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb);
    if (i >= 0) {
        if (words && count > 0) g_ikb[i].has_words = 1;
        else { if (DM_GAME_IKB_WORD_GUARD && g_ikb[i].has_words) g_ikb[i].released_due = 1; g_ikb[i].has_words = 0; }
    }
    pthread_mutex_unlock(&g_ikb_mu);
    return RES_OK;
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard17UnsetUserWordInfoEv", "inline keyboard user words released: the released callback follows on the next Calc (gated on prior SetUserWordInfo when ikb_word_guard is on)", Result, h_ikb_UnsetWords, void *kb) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb);
    if (i >= 0 && (!DM_GAME_IKB_WORD_GUARD || g_ikb[i].has_words)) { g_ikb[i].has_words = 0; g_ikb[i].released_due = 1; }
    pthread_mutex_unlock(&g_ikb_mu);
    return RES_OK;
}

HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard25SetCustomizedDictionariesERKNS0_23CustomizedDictionarySetE", "inline keyboard dictionaries (applet storage): the host keeps none", Result, h_ikb_SetDict, void *kb, const void *d) { (void)kb; (void)d; return RES_OK; }
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard27UnsetCustomizedDictionariesEv", "inline keyboard dictionaries: none kept", Result, h_ikb_UnsetDict, void *kb) { (void)kb; return RES_OK; }
// Appearance setters (sent to the applet with the next request): the host shows no keyboard, so they are ignored
#define IKB_IGNORE(mangled, cname, ...) HLE_FORCE(mangled, "inline keyboard appearance setting (the host does not show the keyboard, ignored)", void, cname, void *kb, __VA_ARGS__) { (void)kb; }
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard13SetWindowModeENS1_10WindowModeE", h_ikb_SetWinMode, int m)
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard14SetFooterAlphaEf", h_ikb_SetFooterA, float a)
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard14SetKeytopAlphaEf", h_ikb_SetKeyA, float a)
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard14SetKeytopScaleEf", h_ikb_SetKeyScale, float a)
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard18SetKeytopTranslateEff", h_ikb_SetKeyMove, float x, float y)
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard15SetTouchEnabledEb", h_ikb_SetTouch, unsigned on)
IKB_IGNORE("_ZN2nn5swkbd14InlineKeyboard26SetHardwareKeyboardEnabledEb", h_ikb_SetHwKbd, unsigned on)
// record SetUtf8Mode so Calc dispatches only the matching callback set
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard11SetUtf8ModeEb", "inline keyboard: records UTF-8 mode so Calc dispatches only the matching callback set", void, h_ikb_SetUtf8Mode, void *kb, unsigned on) {
    pthread_mutex_lock(&g_ikb_mu); int i = ikb_slot(kb); if (i >= 0) g_ikb[i].utf8_mode = on ? 1 : 0; pthread_mutex_unlock(&g_ikb_mu);
}

HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard26IsUsedTouchPointByKeyboardEii", "inline keyboard touch hit test: the keyboard is never shown", unsigned, h_ikb_TouchHit, void *kb, int x, int y) { (void)kb; (void)x; (void)y; return 0; }
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard12GetMaxHeightEv", "inline keyboard height on screen: 400 of the 720 lines (the keyboard is never shown)", int, h_ikb_MaxH, void *kb) { (void)kb; return 400; }
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard12SetInputTextERKNS0_9InputTextE", "inline keyboard: the text it starts from, for Appear's answer and the input box", void, h_ikb_SetText, void *kb, const void *t) {
    pthread_mutex_lock(&g_ikb_mu); pn_hz_ikb_set_text(g_ikb, kb, t); pthread_mutex_unlock(&g_ikb_mu);
}
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard12SetCursorPosEi", "inline keyboard: set cursor (the host does not show it, ignored)", void, h_ikb_SetCursor, void *kb, int pos) { (void)kb; (void)pos; }
HLE_FORCE("_ZN2nn5swkbd14InlineKeyboard8GetImageEPvm", "inline keyboard image: none (returns false)", unsigned, h_ikb_GetImage, void *kb, void *buf, size_t n) { (void)kb; (void)buf; (void)n; return 0; }
// The keyboard draws into a 1280 × 720 picture on hardware; Monster Hunter Rise makes three textures of this size for it (a 0 × 0 answer made its texture creation return null, then a null read at main+0x7713044)
HLE_FORCE("_ZNK2nn5swkbd14InlineKeyboard13GetWindowSizeEPiS2_", "inline keyboard window size: 1280 × 720 as on hardware (no picture is ever delivered)", void, h_ikb_WinSize, const void *kb, int *w, int *h) { (void)kb; if (w) *w = 1280; if (h) *h = 720; }

// test hook lookup for engine/host/tests/t_swkbd.c (built with DM_TEST_HOOKS only)
#ifdef DM_TEST_HOOKS
void *swkbd_ikb_hook(const char *name) {
    if (!strcmp(name, "Appear")) return (void *)h_ikb_Appear;
    if (!strcmp(name, "Calc")) return (void *)h_ikb_Calc;
    if (!strcmp(name, "SetEnter")) return (void *)h_ikb_SetEnter;
    if (!strcmp(name, "SetEnterU8")) return (void *)h_ikb_SetEnterU8;
    if (!strcmp(name, "SetChangedU8")) return (void *)h_ikb_SetChangedU8;
    if (!strcmp(name, "SetUtf8Mode")) return (void *)h_ikb_SetUtf8Mode;
    if (!strcmp(name, "SetReleased")) return (void *)h_ikb_SetReleased;
    if (!strcmp(name, "SetWords")) return (void *)h_ikb_SetWords;
    if (!strcmp(name, "UnsetWords")) return (void *)h_ikb_UnsetWords;
    return NULL;
}
#endif

