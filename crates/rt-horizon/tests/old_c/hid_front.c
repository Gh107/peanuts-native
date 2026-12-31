// SPDX-License-Identifier: GPL-3.0-only
// The join screen of compare_hid_service.c, in a file of its own: the C it includes has a weak default of the same name.
#include <stdint.h>
#include <stdio.h>
#include "../include/pn_horizon.h"
int front_answer, front_joined;
int front_controller_support(const void *arg, int *count) {
    const PnJoinArg *a = arg;
    fprintf(stderr, "<join screen %d %d %d %d>", a->min, a->max, a->single, a->take_over);
    *count = front_joined; return front_answer;
}
