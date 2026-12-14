// map_limit.h (hle_svc.c mem_init_once): which pool the map limit counts against, for the profile's key, DM_MEM_MAP_LIMIT and the platform; no game profile, no platform
#include "map_limit.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    const uint64_t GB = UINT64_C(1) << 30, SW = DM_SWITCH_APP_POOL;
    int f;
    // the default: on, at the larger of the profile's pool and the Switch's (a 1 GB Unity pool chosen for address room maps up to the console's pool)
    assert(map_limit_mode(1, NULL, 0, &f) == ML_SWITCH && f == ML_FROM_HOST);
    assert(map_limit_pool(ML_SWITCH, GB) == SW);
    assert(map_limit_pool(ML_SWITCH, SW) == SW);                       // a profile at the Switch's pool: unchanged
    assert(map_limit_pool(ML_SWITCH, UINT64_C(0xE0000000)) == UINT64_C(0xE0000000));   // a larger pool: the profile's
    // iOS keeps the profile's pool
    assert(map_limit_mode(1, NULL, 1, &f) == ML_PROFILE && f == ML_FROM_HOST);
    assert(map_limit_pool(ML_PROFILE, GB) == GB);
    // the profile's mem_map_limit off still turns it off
    assert(map_limit_mode(0, NULL, 0, &f) == ML_OFF && f == ML_FROM_PROFILE);
    assert(map_limit_mode(0, "", 0, NULL) == ML_OFF);
    // DM_MEM_MAP_LIMIT wins: 2 turns the limit on over a profile's off (the A/B arm of Cult of the Lamb / Castlevania), 1 the old pool, 0 off
    assert(map_limit_mode(0, "2", 0, &f) == ML_SWITCH && f == ML_FROM_ENV);
    assert(map_limit_mode(1, "1", 0, NULL) == ML_PROFILE && map_limit_pool(ML_PROFILE, GB) == GB);
    assert(map_limit_mode(1, "0", 0, NULL) == ML_OFF);
    assert(map_limit_mode(1, "2", 1, NULL) == ML_SWITCH);               // also on iOS, for one run
    assert(map_limit_mode(1, "3", 0, &f) == ML_SWITCH && f == ML_FROM_HOST);   // not a mode: not set
    assert(map_limit_mode(1, "22", 0, NULL) == ML_SWITCH && map_limit_mode(0, "x", 0, NULL) == ML_OFF);
    // GetInfo's reported total (map_limit_lift): a 1 GB profile pool under the Switch's limit is what the game is told until used memory is past it
    const uint64_t MB = UINT64_C(1) << 20, M = 64 * MB;
    assert(map_limit_lift(GB, GB, M, GB, SW) == GB);                     // SetHeapSize to pool - used, then TotalMemorySize: still the profile's pool
    assert(map_limit_lift(GB, GB - 32 * MB, M, GB, SW) == GB);           // within the margin of it: no lift past the profile's pool
    assert(map_limit_lift(GB, GB + 4096, M, GB, SW) == SW);              // past it (only the larger limit allows that): the limit's pool
    assert(map_limit_lift(GB / 2, GB / 2 - 32 * MB, M, GB, SW) == GB);   // a lower reported total (low-RAM keys): lifted to the profile's pool, as before
    assert(map_limit_lift(GB / 2, GB / 4, M, GB, SW) == GB / 2);         // far from it: unchanged
    assert(map_limit_lift(GB / 2, GB + 4096, M, GB, SW) == SW);          // used past the profile's pool at the first read: the limit's pool
    assert(map_limit_lift(SW / 2, SW - MB, M, SW, SW) == SW && map_limit_lift(SW, SW + MB, M, SW, SW) == SW);   // a profile at the Switch's pool: as before
    assert(map_limit_lift(GB / 2, GB / 2, M, GB, GB) == GB && map_limit_lift(GB, 2 * GB, M, GB, GB) == GB);     // limit off or at the profile's pool: as before
    printf("map limit passed\n");
    return 0;
}
