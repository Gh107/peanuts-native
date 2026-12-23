// SPDX-License-Identifier: GPL-3.0-only
// The command memory rooms of rt-nvn against the C code they were ported from: the same random operations on both, and the same results and tables after every one. The numbers are the same in every run.
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_nvn_cmdarena.h"
#include "pn_nvn.h"

enum { ROOM_SEEDS = 50, ROOM_OPS = 3000 };

static int seed, op;
static char doing[160];   // the current operation, for the message of a difference
static uint64_t random_state;

static void start_seed(int s) {
    seed = s;
    random_state = (uint64_t)s * 0x9E3779B97F4A7C15ull;
}

static unsigned random_below(unsigned n) {   // xorshift64
    random_state ^= random_state << 13;
    random_state ^= random_state >> 7;
    random_state ^= random_state << 17;
    return (unsigned)(random_state >> 11) % n;
}

static int one_in(unsigned n) { return random_below(n) == 0; }

static void now_doing(const char *format, ...) {
    va_list args;
    va_start(args, format);
    vsnprintf(doing, sizeof doing, format, args);
    va_end(args);
}

static void same(const char *what, long long c, long long rust) {
    if (c == rust) return;
    printf("DIFFERENT at seed %d, operation %d (%s): %s is %lld in C, %lld in Rust\n", seed, op, doing, what, c, rust);
    exit(1);
}
#define SAME(what, c, rust) same(what, (long long)(intptr_t)(c), (long long)(intptr_t)(rust))

// A state the operations must have come through, or the comparison shows nothing about it
static void reached(const char *state, long times) {
    printf("  %-58s %ld\n", state, times);
    if (times) return;
    printf("NOT REACHED: %s\n", state);
    exit(1);
}

// ---------- command memory rooms ----------

static nvn_cmdarena c_rooms;
static PnNvnCmdRooms rust_rooms;
static uint8_t *next_chunk;                               // made-up addresses: no byte of a chunk is read or written
static struct { uint8_t *start, *end; } commands[8];      // the command buffers' segments

static struct { long given_back, not_given_back, chunks, unaligned, too_small, reopened, all_open; } rooms_seen;

static void compare_rooms(void) {
    SAME("seq", c_rooms.seq, rust_rooms.seq);
    for (int i = 0; i < NVN_CMDARENA_LANES; i++) {
        SAME("a lane's cur", c_rooms.l[i].cur, rust_rooms.lanes[i].cur);
        SAME("a lane's end", c_rooms.l[i].end, rust_rooms.lanes[i].end);
        SAME("a lane's room", c_rooms.l[i].room, rust_rooms.lanes[i].room);
        SAME("a lane's seq", c_rooms.l[i].seq, rust_rooms.lanes[i].seq);
    }
}

static void set_segment(int command, uint8_t *room, size_t size) {
    if (!room) return;
    commands[command].start = room;
    commands[command].end = room + size;
}

static void grant_room(int command, size_t size) {
    now_doing("grant %zu bytes to command buffer %d", size, command);
    int lane = nvn_cmdarena_lane_pick(&c_rooms);
    rooms_seen.all_open += c_rooms.l[lane].room != NULL;
    uint8_t *c = nvn_cmdarena_take(&c_rooms, lane, size);
    SAME("the room", c, pn_nvn_cmd_room(&rust_rooms, size));
    if (!c) {
        size_t length = one_in(5) ? random_below(5000) : 65536;
        now_doing("grant %zu bytes to command buffer %d from a new chunk of %zu", size, command, length);
        nvn_cmdarena_add(&c_rooms, lane, next_chunk, length);
        c = nvn_cmdarena_take(&c_rooms, lane, size);
        SAME("the room", c, pn_nvn_cmd_room_in(&rust_rooms, next_chunk, length, size));
        rooms_seen.chunks++;
        rooms_seen.unaligned += (uintptr_t)next_chunk % 8 != 0;
        rooms_seen.too_small += c == NULL;
        next_chunk += length + (one_in(2) ? random_below(20) : 0);
    }
    set_segment(command, c, size);
}

static void end_recording(int command) {
    uint8_t *start = commands[command].start, *end = commands[command].end;
    uint8_t *written_to = start ? start + random_below((unsigned)(end - start) + 2) : NULL;   // at most a byte past the end
    now_doing("end command buffer %d at %p, segment end %p", command, (void *)written_to, (void *)end);
    int c = nvn_cmdarena_end(&c_rooms, written_to, end);
    SAME("given back", c, pn_nvn_cmd_room_end(&rust_rooms, written_to, end));
    if (c) {
        commands[command].start = commands[command].end = written_to;
        rooms_seen.given_back++;
    } else if (start) {
        rooms_seen.not_given_back++;
    }
}

static void reopen_room(int command, size_t size) {
    uint8_t *at = commands[command].end;
    now_doing("reopen %zu bytes at %p for command buffer %d", size, (void *)at, command);
    int lane = nvn_cmdarena_lane_at(&c_rooms, at);
    uint8_t *c = lane < 0 ? NULL : nvn_cmdarena_take(&c_rooms, lane, size);
    SAME("the room", c, pn_nvn_cmd_room_reopen(&rust_rooms, at, size));
    rooms_seen.reopened += c != NULL;
    set_segment(command, c, size);
}

static void run_rooms(int s) {
    start_seed(s);
    memset(&c_rooms, 0, sizeof c_rooms);
    memset(&rust_rooms, 0, sizeof rust_rooms);
    memset(commands, 0, sizeof commands);
    next_chunk = (uint8_t *)0x100000;

    for (op = 0; op < ROOM_OPS; op++) {
        int command = (int)random_below(8);
        unsigned kind = random_below(10);
        size_t size = one_in(4) ? random_below(9000) : 4096;
        if (kind < 4) grant_room(command, size);
        else if (kind < 8) end_recording(command);
        else reopen_room(command, size);
        compare_rooms();
    }
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    for (int s = 1; s <= ROOM_SEEDS; s++) run_rooms(s);
    printf("command memory rooms: the same over %d seeds of %d operations\n", ROOM_SEEDS, ROOM_OPS);
    reached("tails given back", rooms_seen.given_back);
    reached("recordings that gave no tail back", rooms_seen.not_given_back);
    reached("grants with every lane's room open", rooms_seen.all_open);
    reached("new chunks", rooms_seen.chunks);
    reached("unaligned chunks", rooms_seen.unaligned);
    reached("chunks too small for the room", rooms_seen.too_small);
    reached("rooms reopened", rooms_seen.reopened);
    return 0;
}
