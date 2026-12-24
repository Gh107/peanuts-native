// Mii service layer (nn::mii::Database, the Mii editor applet). On hardware Database talks to the mii:u service (an IDatabaseService the SDK keeps at Database +0) and AppendMii /
// ShowMiiEdit start the MiiEdit library applet; the host has neither. It answers as a console with no Mii of its own: the six default Miis, an empty database, and the editor cancelled.
// Mario Kart 8 Deluxe (SDK 4.4.0) initializes a Database at boot (mii:e and mii:u were the first services it opened itself) and builds 12 random Miis for its title screen's demo race; their
// heads are drawn by the SDK's Mii rendering code linked into main, from the MiiModel system data (the host's stand-in below, mounted by hle_fs.c MountSystemData).
// What the Miis are, which of them a query gives and the stand-in's bytes are Rust's (pn_hz_mii_*, crates/rt-horizon/src/mii.rs); here are the entry points, the player's file and the log
#include "hle.h"
#include "../include/pn_rt_env.h"
#include "../include/pn_horizon.h"
#include <sys/stat.h>

uint64_t dm_entropy64(void);

#define MII_RES_NOT_FOUND 0x87Eu        // nn::mii module 126, description 4
#define MII_RES_CANCELED 0xE7Eu         // description 7: the player closed the applet (the SDK's ShowMiiEdit treats it as success)
#define MII_RES_TEST_MODE 0x1987Eu      // description 204: importing a database needs the system's test mode

// The object keeps its service pointer at +0, which the constructor zeroes and the destructor releases through its vtable when set; the host never sets it
HLE_FORCE_BIG("_ZN2nn3mii8Database10InitializeEv", "mii:u service; the host's database: the six default Miis, none of the console's own", Result, h_mii_Init, void *self) {   // big stack (LOG, fopen)
    (void)self; LOG("mii: Database::Initialize (the six default Miis, none of the console's own)"); return RES_OK;
}
HLE_FORCE("_ZN2nn3mii8Database8FinalizeEv", "mii:u service; nothing to release", void, h_mii_Fin, void *self) { (void)self; }
HLE_FORCE("_ZNK2nn3mii8Database11IsAvailableEv", "mii:u service; always available", int, h_mii_Avail, const void *self) { (void)self; return 1; }
HLE_FORCE("_ZN2nn3mii8Database9IsUpdatedEi", "mii:u service; the empty database never changes", int, h_mii_Updated, void *self, int src) { (void)self; (void)src; return 0; }
HLE_FORCE("_ZNK2nn3mii8Database14IsFullDatabaseEv", "mii:u service; empty, so not full", int, h_mii_Full, const void *self) { (void)self; return 0; }
// the player's own Miis, made in the Android app's Settings › Miis (dev.peanuts.mii.MiiStore) and handed over as DM_MII_DB=<file>: "PNMII1\0\0", a u32
// count, then that many 0x58-byte CharInfo records. They are the console's database (source 1): Database::Get lists them before the six default Miis, GetIndex and
// UpdateLatest find them by create ID. A record that fails the ranges CharInfoRaw::Verify checks is skipped (a game's CharInfoAccessor::IsValid would refuse it)
enum { MII_DB_MAX = 100 };
static PnMiiInfo g_mii_db[MII_DB_MAX]; static int g_mii_db_n;   // 0 until mii_db_load publishes it
// loaded once under pthread_once (the array is complete before the count is published), only from the big-stack take-overs
static pthread_once_t g_mii_once = PTHREAD_ONCE_INIT;
static void mii_db_load(void) {
    int n_ok = 0;
    const char *path = pn_env_get("DM_MII_DB"); if (!path || !*path) { g_mii_db_n = 0; return; }
    FILE *f = fopen(path, "rb"); if (!f) { if (errno != ENOENT) LOG("[RED] mii: cannot open DM_MII_DB %s: %s", path, strerror(errno)); g_mii_db_n = 0; return; }   // no file yet: no Miis of the player's
    uint8_t h[12]; uint32_t n = 0;
    if (fread(h, 1, 12, f) == 12 && !memcmp(h, "PNMII1\0\0", 8)) {
        memcpy(&n, h + 8, 4);
        for (uint32_t i = 0; i < n && n_ok < MII_DB_MAX; i++) {
            PnMiiInfo c; if (fread(&c, 1, sizeof c, f) != sizeof c) break;
            if (pn_hz_mii_valid(&c)) g_mii_db[n_ok++] = c; else LOG("[RED] mii: Mii %u of DM_MII_DB is out of range, skipped", i);
        }
    } else LOG("[RED] mii: DM_MII_DB %s is not a Mii file", path);
    fclose(f);
    LOG("mii: %d of the player's own Miis (DM_MII_DB)", n_ok);
    g_mii_db_n = n_ok;   // published last
}
static int mii_db(void) { pthread_once(&g_mii_once, mii_db_load); return g_mii_db_n; }
HLE_FORCE_BIG("_ZNK2nn3mii8Database8GetCountEi", "mii:u service; the player's Miis and the six default Miis", int, h_mii_Count, const void *self, int src) {   // big stack (LOG, fopen)
    (void)self; return pn_hz_mii_count(mii_db(), src);
}
HLE_FORCE_BIG("_ZN2nn3mii8Database3GetEPiPNS0_15CharInfoElementEii", "mii:u service; the six default Miis", Result, h_mii_GetE, void *self, int *out, void *buf, int n, int src) {   // big stack (LOG, fopen)
    (void)self; int own = mii_db();
    *out = pn_hz_mii_get(g_mii_db, own, src, buf, n, true);
    return RES_OK;
}
HLE_FORCE_BIG("_ZN2nn3mii8Database3GetEPiPNS0_8CharInfoEii", "mii:u service; the six default Miis", Result, h_mii_Get, void *self, int *out, void *buf, int n, int src) {   // big stack (LOG, fopen)
    (void)self; int own = mii_db();
    *out = pn_hz_mii_get(g_mii_db, own, src, buf, n, false);
    return RES_OK;
}
HLE_FORCE_BIG("_ZNK2nn3mii8Database8GetIndexEPiRKNS0_8CharInfoE", "mii:u service; the player's Miis by create ID", Result, h_mii_Index, const void *self, int *out, const void *info) {   // big stack (LOG, fopen)
    (void)self; int own = mii_db();
    int i = pn_hz_mii_find(g_mii_db, own, info);
    *out = i;
    return i >= 0 ? RES_OK : MII_RES_NOT_FOUND;
}
HLE_FORCE_BIG("_ZNK2nn3mii8Database12UpdateLatestEPNS0_8CharInfoEi", "mii:u service; the player's Miis by create ID", Result, h_mii_Latest, const void *self, void *info, int src) {   // big stack (LOG, fopen)
    (void)self; int own = src & 1 ? mii_db() : 0;   // SourceFlag 1, the database: a saved Mii of the player's comes back as it is now
    int i = pn_hz_mii_find(g_mii_db, own, info);
    if (i < 0) return MII_RES_NOT_FOUND;
    memcpy(info, &g_mii_db[i], sizeof(PnMiiInfo));
    return RES_OK;
}
// RandomDesc {age, gender, race}: gender 0 male, 1 female, 2 either. The host's "random" Mii is the default one of that gender
HLE_FORCE("_ZN2nn3mii8Database11BuildRandomEPNS0_8CharInfoERKNS0_10RandomDescE", "mii:u service; the default Mii", Result, h_mii_Random, void *self, PnMiiInfo *out, const int *desc) {
    (void)self; uint64_t low = dm_entropy64(), high = dm_entropy64();
    pn_hz_mii_random(desc ? desc[1] : 0, low, high, out);
    return RES_OK;
}
HLE_FORCE("_ZNK2nn3mii8Database12BuildDefaultEPNS0_8CharInfoEi", "mii:u service; default Mii <index>", Result, h_mii_Default, const void *self, PnMiiInfo *out, int index) {
    (void)self;
    pn_hz_mii_default(index, out);
    return RES_OK;
}
HLE_FORCE("_ZN2nn3mii8Database6FormatEv", "mii:u service; the database is already empty", Result, h_mii_Format, void *self) { (void)self; return RES_OK; }
HLE_FORCE_BIG("_ZN2nn3mii8Database6ImportEPKvm", "mii:u service; importing needs the system's test mode", Result, h_mii_Import, void *self, const void *p, size_t n) {   // big stack (LOG, fopen)
    (void)self; (void)p; LOG("[RED] mii: Database::Import of %zu bytes refused (the host has no test mode)", n); return MII_RES_TEST_MODE;
}
HLE_FORCE_BIG("_ZNK2nn3mii8Database6ExportEPvm", "mii:u service; nothing to export", Result, h_mii_Export, const void *self, void *p, size_t n) {   // big stack (LOG, fopen)
    (void)self; (void)p; (void)n; LOG("[RED] mii: Database::Export refused"); return MII_RES_TEST_MODE;
}
// MiiModel system data (0100000000000802) stand-in: the firmware's files are not the host's to ship, so it writes files of the same layout in which every part is absent
static int mii_write(const char *dir, const char *name, size_t size, void (*make)(uint8_t *)) {
    char p[1280]; snprintf(p, sizeof p, "%s/%s", dir, name);
    uint8_t *b = malloc(size); FILE *f = fopen(p, "wb");
    if (b) make(b);
    int ok = b && f && fwrite(b, 1, size, f) == size;
    if (f && fclose(f)) ok = 0;
    free(b);
    if (!ok) LOG("[RED] mii: cannot write the MiiModel stand-in %s", p);
    return ok;
}
int dm_mii_standin(const char *dir) {   // written once per process (the query and the mount both ask), so a host with another layout never leaves old files behind
    static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER; static int done;
    pthread_mutex_lock(&mu);
    if (done) { pthread_mutex_unlock(&mu); return done > 0; }
    char p[1024]; strlcpy(p, dir, sizeof p);
    for (char *s = p + 1; *s; s++) if (*s == '/') { *s = 0; mkdir(p, 0755); *s = '/'; }
    mkdir(p, 0755);
    static const char *tex[] = {"NXTextureLowLinear.dat", "NXTextureLowSRGB.dat", "NXTextureMidLinear.dat", "NXTextureMidSRGB.dat"}, *shape[] = {"ShapeMid.dat", "ShapeHigh.dat"};
    int ok = 1;
    for (int i = 0; i < 4; i++) ok &= mii_write(dir, tex[i], PN_MII_TEXTURE_FILE, pn_hz_mii_texture_file);
    for (int i = 0; i < 2; i++) ok &= mii_write(dir, shape[i], PN_MII_SHAPE_FILE, pn_hz_mii_shape_file);
    LOG("mii: MiiModel system data is the host's stand-in (no textures, every shape one degenerate triangle: Mii heads draw nothing) in %s", dir);
    done = ok ? 1 : -1;
    pthread_mutex_unlock(&mu);
    return ok;
}

// The Mii editor (MiiEdit library applet): the player closed it without adding a Mii
HLE_FORCE_BIG("_ZN2nn3mii9AppendMiiEPi", "MiiEdit applet; cancelled", Result, h_mii_Append, int *index) { DM_APPLET("Mii editor"); (void)index; LOG("mii: AppendMii (the host has no Mii editor: cancelled)"); return MII_RES_CANCELED; }   // big stack (DM_APPLET logs; a game thread's small stack overflowed in AppendMii)
HLE_FORCE_BIG("_ZN2nn3mii11ShowMiiEditEv", "MiiEdit applet; closed at once", Result, h_mii_Edit, void) { DM_APPLET("Mii editor"); LOG("mii: ShowMiiEdit (the host has no Mii editor)"); return RES_OK; }   // big stack (DM_APPLET logs; a game thread's small stack overflowed in AppendMii)
