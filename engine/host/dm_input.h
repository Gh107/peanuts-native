// Front end (Mac keyboard / iOS touchscreen) -> nn::hid input state. Button bits match nn::hid::NpadButton:
// A0 B1 X2 Y3 StickL4 StickR5 L6 R7 ZL8 ZR9 Plus10 Minus11 Left12 Up13 Right14 Down15; sticks ±32767.
#pragma once
#include <stdint.h>
// Button bits (= nn::hid::NpadButton bit order; the DM_KEYS key-name table in host_os/hid/keys.rs is generated from here). Frontends always compose buttons from these names.
enum {
    DM_BTN_A = 1u << 0, DM_BTN_B = 1u << 1, DM_BTN_X = 1u << 2, DM_BTN_Y = 1u << 3,
    DM_BTN_LS = 1u << 4, DM_BTN_RS = 1u << 5, DM_BTN_L = 1u << 6, DM_BTN_R = 1u << 7,
    DM_BTN_ZL = 1u << 8, DM_BTN_ZR = 1u << 9, DM_BTN_PLUS = 1u << 10, DM_BTN_MINUS = 1u << 11,
    DM_BTN_LEFT = 1u << 12, DM_BTN_UP = 1u << 13, DM_BTN_RIGHT = 1u << 14, DM_BTN_DOWN = 1u << 15,
};
#define DM_BTN_SHAKE (1ull << 63)   // not an NpadButton: the controller is shaken while set (its six-axis sensor, host_os/hid/motion.rs); never reaches the game's buttons
#define DM_STICK_MAX 32767
void dm_input_set(uint64_t buttons, int32_t lx, int32_t ly, int32_t rx, int32_t ry);
// The cheat VM's key mask (host_os/cheats.rs): every input source's button bits (0..15 in the enum above) ORed and the
// merged axes' eight stick-direction bits (16..23), one flat bitset; no latches are consumed (the game's own reads
// keep them). The NpadButton SL / SR bits (24 / 25) never fire: no input source of this host reports them
uint64_t dm_cheats_keys(void);
// Physical controller path (Mac / iOS GameController): stored separately from keyboard / touch and scripted input (DM_KEYS / DM_CTL); when the game reads player 1,
// buttons are ORed bitwise and each stick axis takes whichever source is deflected more. All 0 when no controller is connected.
// dm_pad_set_player sets player n + 1's, which the game reads on its own npad (host_os/hid/pad.rs) while
// dm_pad_players has its bit set; a player whose npad the game does not support (SetSupportedNpadIdType) feeds player 1 instead, so a one-player game sees every controller
#define DM_PLAYERS 8   // npads No1..No8; player 1 is the Handheld npad in handheld mode (DM_OPMODE=0)
void dm_pad_set_player(int player, uint64_t buttons, int32_t lx, int32_t ly, int32_t rx, int32_t ry);   // player 0..DM_PLAYERS-1 (player 1..8)
void dm_pad_players(uint32_t mask);   // bit p: player p + 1 has a controller; player 1 always counts as connected (the keyboard, the touch gamepad, DM_KEYS)
// the companion runtime's side of the pad (host_os/hid/pad.rs, engine/peanuts): player 1's state before the gate, and the gate fill applies to what the game reads
void dm_pad_raw(uint32_t *npad, uint64_t *buttons, int32_t axes[4]);
// The companion's virtual pad for player 1: a source of its own, ORed with keyboard / touch (dm_input_set), so neither writes over the other
void dm_companion_pad_set(uint64_t buttons, int32_t lx, int32_t ly, int32_t rx, int32_t ry);
extern void (*_Atomic dm_pad_gate)(int slot, uint64_t *buttons, int32_t axes[4]);

uint32_t dm_pad_usable(void);   // bit p: the game reads player p + 1 (its npad is supported; every player in a one-player game), for pn_hz_slot_fill
void dm_pad_usable_callback(void (*fn)(void));   // the front end's: called on a guest thread when the supported npads change and when the controller applet opens
// The game's assignments (host_os/hid.rs SwapNpadAssignment, DisconnectNpad), on a guest thread: DM_PAD_SWAP the controllers of players a and b trade places, DM_PAD_DISCONNECT
// player a's controller lets go of it until it presses a button again
enum { DM_PAD_SWAP = 0, DM_PAD_DISCONNECT = 1 };
void dm_pad_assign_callback(void (*fn)(int op, int a, int b));
// Live controller motion (host_os/hid/motion.rs, crates/rt-horizon/src/motion.rs): player 0..DM_PLAYERS-1's gyro and accelerometer as GameController reports them, acceleration in G (gravity direction,
// (0, 0, -1) face up) and rotation rate in rad/s, in Apple's controller frame. While samples keep coming the player's six-axis sensor follows the controller; dm_motion_clear stops it
void dm_motion_set(int player, const float acc[3], const float rot[3]);
void dm_motion_sens(float factor);   // the phone's rotation rates times this from now on (DM_MOTION_SENS sets the start value)
void dm_motion_clear(int player);   // clears GameController motion; another fresh source can take over
// Player 0 only: the phone's own sensors in the Switch frame, kept separate, so DM_MOTION_AXES does not apply. sample_ns is the sample's own time on the host clock (now_ns;
// 0: now), so that samples that arrive together keep their real spacing; stale and reordered samples are ignored
void dm_motion_set_switch_at(int player, const float acc[3], const float rot[3], uint64_t sample_ns);
