// SPDX-License-Identifier: GPL-3.0-only
// The descriptor pool ranges and the command memory rooms of rt-nvn against the C code they were ported from: the same
// random operations on both, and the same results and tables after every one. The numbers are the same in every run.
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_nvn_cmdarena.h"
#include "old_nvn_dpool.h"
#include "pn_nvn.h"

enum { POOL_SEEDS = 36, POOL_OPS = 3000, ROOM_SEEDS = 50, ROOM_OPS = 3000 };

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

// ---------- descriptor pools ----------

static const int limits[] = {0, 16384, NVN_DPOOL_TEX_IDS, 4096};
static nvn_dpool_tab c_pools;
static PnNvnDescPools rust_pools;
static char pool_objects[6000], storages[200];   // only their addresses are used

static struct {
    long full, given_up, given_up_after_wrap, at_limit[4], large_refused, small_refused, aliases, captured, ids[4];
} pools_seen;

static int random_entries(int with_large) {
    static const int small[] = {257, 272, 300, 512}, any[] = {1, 256, 513, 2304, 4096, 1 << 20};
    if (!with_large || !one_in(4)) return small[random_below(4)];
    if (one_in(4)) return 1 + (int)random_below(5000);
    return any[random_below(6)];
}

static void compare_pools(void) {
    SAME("n", c_pools.n, rust_pools.n);
    SAME("next", c_pools.next, rust_pools.next);
    SAME("hint", c_pools.hint, rust_pools.hint);
    SAME("clock", c_pools.clock, rust_pools.clock);
    SAME("evicted", c_pools.evicted, rust_pools.evicted);
    if (op % 64 == 0) SAME("live pools", nvn_dpool_live(&c_pools), pn_nvn_dp_live(&rust_pools));
    for (int i = 0; i < c_pools.n; i++) {
        const nvn_dpool_ent *c = &c_pools.e[i];
        const PnNvnDescPool *rust = &rust_pools.e[i];
        SAME("a slot's pool", c->pool, rust->pool);
        SAME("a slot's base", c->base, rust->base);
        SAME("a slot's lo", c->lo, rust->lo);
        SAME("a slot's cap", c->cap, rust->cap);
        SAME("a slot's small", c->small, rust->small);
        SAME("a slot's store", c->store, rust->store);
        SAME("a slot's last use", c->use, rust->used);
    }
}

static void add_pool(int pool, int entries, int storage, int limit_index, unsigned first_clock) {
    const void *object = &pool_objects[pool];
    const void *store = storage < 0 ? NULL : &storages[storage];
    now_doing("add pool %d, %d entries, storage %d", pool, entries, storage);
    int slots_before = c_pools.n;
    unsigned evicted_before = c_pools.evicted;

    int c = nvn_dpool_add2(&c_pools, object, entries, store);
    int rust = pn_nvn_dp_add(&rust_pools, object, entries, store);
    SAME("the base", c, rust);

    int slot = nvn_dpool_slot(&c_pools, object);
    if (slot < 0) {
        if (entries > NVN_DPOOL_RESERVED && entries <= NVN_DPOOL_SMALL) pools_seen.small_refused++;
        else pools_seen.large_refused++;
    } else if (store && !c_pools.e[slot].cap) {
        pools_seen.aliases++;
    }
    if (c_pools.evicted != evicted_before) {
        pools_seen.given_up++;
        pools_seen.given_up_after_wrap += c_pools.clock < first_clock;
        pools_seen.at_limit[limit_index] += slots_before < NVN_NDPOOL;   // slots left: the limit was the reason
    }
}

static void release_pool(int pool) {
    now_doing("release pool %d", pool);
    nvn_dpool_release(&c_pools, &pool_objects[pool]);
    pn_nvn_dp_release(&rust_pools, &pool_objects[pool]);
}

static void use_pool(int pool, int id) {
    now_doing("ID %d of pool %d", id, pool);
    int why, small;
    int c = nvn_dpool_id(&c_pools, &pool_objects[pool], id, &why, &small);
    PnNvnDescId rust = pn_nvn_dp_id(&rust_pools, &pool_objects[pool], id);
    SAME("the host ID", c, rust.id);
    SAME("why", why, rust.why);
    SAME("small", small, rust.small);
    SAME("the slot", nvn_dpool_slot(&c_pools, &pool_objects[pool]), pn_nvn_dp_slot(&rust_pools, &pool_objects[pool]));
    pools_seen.ids[why]++;
}

// A frame capture's pool. nvn_dpool.c wrote it into the C table itself
static void put_captured_pool(int pool, int base) {
    now_doing("put pool %d at base %d", pool, base);
    if (c_pools.n < NVN_NDPOOL) {
        c_pools.e[c_pools.n++] = (nvn_dpool_ent){.pool = &pool_objects[pool], .base = base, .lo = base};
        pools_seen.captured++;
    }
    pn_nvn_dp_put(&rust_pools, &pool_objects[pool], base);
}

static void run_pools(int s) {
    static const unsigned object_counts[] = {300, 1500, 6000};
    static const unsigned first_clocks[] = {0, 0x7ffffc00u, 0xfffffc00u};   // soon past the sign bit, or 0 again
    start_seed(s);
    int limit_index = s % 4;
    unsigned objects = object_counts[random_below(3)];
    unsigned release_percent = random_below(3) * 8;
    unsigned shared_storage = random_below(3);   // of 3 pools, how many get one of the few storages
    int with_large = limits[limit_index] == NVN_DPOOL_TEX_IDS || one_in(2);   // small pools alone never fill 16 M
    unsigned first_clock = first_clocks[s % 3];

    memset(&c_pools, 0, sizeof c_pools);
    memset(&rust_pools, 0, sizeof rust_pools);
    c_pools.limit = rust_pools.limit = limits[limit_index];
    c_pools.clock = rust_pools.clock = first_clock;

    for (op = 0; op < POOL_OPS; op++) {
        int pool = (int)random_below(objects);
        unsigned percent = random_below(100);
        if (percent < 55) {
            int entries = random_entries(with_large);
            int storage = random_below(3) < shared_storage ? (int)random_below(sizeof storages) : -1;
            add_pool(pool, entries, storage, limit_index, first_clock);
        } else if (percent < 55 + release_percent) {
            release_pool(pool);
        } else if (percent == 99 && one_in(10)) {
            put_captured_pool(pool, (int)random_below(100000));
        } else {
            use_pool(pool, (int)random_below(700));
        }
        compare_pools();
    }
    pools_seen.full += c_pools.n == NVN_NDPOOL;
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
    for (int s = 1; s <= POOL_SEEDS; s++) run_pools(s);
    printf("descriptor pools: the same over %d seeds of %d operations\n", POOL_SEEDS, POOL_OPS);
    reached("tables with every slot taken", pools_seen.full);
    reached("small pools given up", pools_seen.given_up);
    reached("small pools given up after the clock wrapped", pools_seen.given_up_after_wrap);
    reached("small pools given up at the limit of 16384", pools_seen.at_limit[1]);
    reached("small pools given up at the limit of 16 M", pools_seen.at_limit[2]);
    reached("small pools given up at the limit of 4096", pools_seen.at_limit[3]);
    reached("large pools refused", pools_seen.large_refused);
    reached("small pools refused", pools_seen.small_refused);
    reached("pools sharing a range over the same storage", pools_seen.aliases);
    reached("captured pools", pools_seen.captured);
    reached("IDs placed", pools_seen.ids[PnNvnDescIdWhy_Placed]);
    reached("reserved IDs skipped", pools_seen.ids[PnNvnDescIdWhy_Reserved]);
    reached("IDs of a pool given up", pools_seen.ids[PnNvnDescIdWhy_GivenUp]);
    reached("IDs of a pool never placed", pools_seen.ids[PnNvnDescIdWhy_NeverPlaced]);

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
