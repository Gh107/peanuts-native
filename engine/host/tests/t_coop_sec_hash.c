// PEANUTS: Peanuts Co-op's SecurityConfig hash (engine/peanuts/coop/coop_ldn.c sec_config_hash, its README's "The passphrase hash"): only the mode, the
// size and the first PassphraseSize bytes count. Builds against the module (COOP_DIR) on any POSIX host.
#include "coop_ldn.c"
#include <assert.h>
int main(void) {
    uint8_t a[0x44], b[0x44];
    memset(a, 0xAA, sizeof a); memset(b, 0x55, sizeof b);   // different leftovers past the passphrase
    a[0] = b[0] = 1; a[1] = b[1] = 0; a[2] = b[2] = 32; a[3] = b[3] = 0;
    for (int i = 0; i < 32; i++) a[4 + i] = b[4 + i] = (uint8_t)(i * 7 + 3);
    assert(sec_config_hash(a) == sec_config_hash(b));        // same game passphrase: same hash
    assert(fnv64(a, 0x44) != fnv64(b, 0x44));                // the old hash disagreed
    b[9] ^= 1; assert(sec_config_hash(a) != sec_config_hash(b));   // another passphrase: another hash
    b[9] ^= 1; b[0] = 2; assert(sec_config_hash(a) != sec_config_hash(b));   // another security mode
    b[0] = 1; b[2] = 31; assert(sec_config_hash(a) != sec_config_hash(b));   // another length
    uint8_t z[0x44] = {0}; z[0] = 1; z[2] = 16; for (int i = 0; i < 16; i++) z[4 + i] = (uint8_t)(0x41 + i);
    assert(sec_config_hash(z) == fnv64(z, 0x44));            // zero leftovers: the hash older builds compute
    uint8_t o[0x44]; memset(o, 7, sizeof o); o[2] = 0xFF; o[3] = 0xFF;
    assert(sec_config_hash(o) == fnv64(o, 0x44));            // a size over 64 counts as 64
    puts("co-op SecurityConfig hash: 7 checks, 0 failed");
    return 0;
}
