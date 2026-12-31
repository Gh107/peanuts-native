// Game vibration state, before adapting it to a phone or controller.
#pragma once
#include "dm_input.h"
#include "../include/pn_horizon.h"

typedef PnVibration dm_vibration;
typedef PnVibrationUpdate dm_vibration_update;
typedef PnHapticState dm_haptic_state;
typedef PnHapticLevel dm_haptic_level;
enum { DM_HAPTICS_INACTIVE = 1, DM_HAPTICS_INTERRUPTED = 2 };

_Static_assert(sizeof(dm_vibration) == 16, "VibrationValue");
_Static_assert(DM_PLAYERS == PN_PAD_PLAYERS, "haptic player slots");
