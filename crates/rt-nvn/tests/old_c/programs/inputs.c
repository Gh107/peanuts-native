// The game: programs made, copied by value, bound, drawn, finalized and their memory reused, in a random order that is the same in every run
enum { STEPS = 120000, LINE = 1000 };
static uint64_t random_state = 0x9e3779b97f4a7c15ull;
static unsigned below(unsigned n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (unsigned)(random_state >> 11) % n;
}
static void random_bytes(uint8_t *p, size_t n) { for (size_t i = 0; i < n; i++) p[i] = (uint8_t)below(256); }

// The copies the records named, numbered in the order they came: two binds that share one have the same number. What each held must be there at the end
enum { COPIES = 1 << 20 };
static struct { const prog_t *at; uint32_t number; uint64_t held; } copies[COPIES];
static uint32_t ncopies;
static uint64_t held(const prog_t *p) {
    const prog_snap_t *s = (const prog_snap_t *)p; uint64_t before = sum; sum = 0xcbf29ce484222325ull;
    num(p->magic); num(p->nstage); num(p->serial);
    for (int i = 0; i < 6; i++) { num(data_at(p->sd[i].data)); num(section_at(p->sd[i].control)); }
    mix(s->key, sizeof s->key); num(s->ok);
    uint64_t h = sum; sum = before; return h;
}
static unsigned copy_slot(const prog_t *p) {
    unsigned i = (unsigned)(((uintptr_t)p >> 3) * 2654435761u) % COPIES;
    while (copies[i].at && copies[i].at != p) i = (i + 1) % COPIES;
    return i;
}
static const prog_t *bound[16];   // some of the copies, for keys asked of a record's program later
static uint64_t seen[8];

static void bind(prog_t *p) {
    h_nvnCommandBufferBindProgram(NULL, (const NVNprogram *)p, (int)below(64));
    const p_bind_program *r = (const p_bind_program *)(record + 1);
    num((uint64_t)r->stages); num(object_at(r->prog));
    if (!r->prog || object_at(r->prog) != 1000) { seen[0]++; return; }
    if ((const uint64_t *)r->prog > record && (const uint64_t *)r->prog < record + 64) { seen[1]++; num((uint64_t)((const uint64_t *)r->prog - record)); num(held(r->prog)); return; }
    unsigned i = copy_slot(r->prog);
    if (!copies[i].at) { copies[i].at = r->prog; copies[i].number = ++ncopies; copies[i].held = held(r->prog); seen[2]++; } else seen[3]++;
    num(copies[i].number); num(held(r->prog));
    bound[below(16)] = r->prog;
}
static void ask(const prog_t *p) {
    for (unsigned st = 0; st < 8; st++) {
        uint8_t key[8] = {0}; int ready = p->magic == PROG_SNAP_MAGIC ? 0 : KEY_READY(p, st);
        int got = prog_key(p, st, key); num((uint64_t)ready); num((uint64_t)got); if (got) mix(key, 8);
        seen[4] += (uint64_t)(got && !ready); seen[5] += (uint64_t)ready;
    }
}
static void new_section(uint8_t *c) {
    static const uint32_t own[] = {0, 0x48, 0x75f, 0x760, 0x761, 0x850, 0x87f, 0x880, 0x881, 0xffffffff};
    random_bytes(c, 0x900);
    uint32_t code = below(12) ? below(AREA) + 1 : below(2) ? 0 : (1u << 24) + below(3), n = own[below(10)], magic = 0x98761234u, version = below(6) ? 0xc9 : 0xc8;
    memcpy(c + 0x20, &n, 4); memcpy(c + 0x704, &code, 4);
    if (below(4) == 0) { memcpy(c, &magic, 4); memcpy(c + 4, &version, 4); memcpy(c + 0x44, &code, 4); }
}
static void lens(const uint8_t *c) { uint32_t nctl = 0, ncode = 0; CTL_LENS(c, &nctl, &ncode); num(nctl); num(ncode); }

static void step(void) {
    prog_t *p = &objects[below(OBJECTS)];
    switch (below(20)) {
    case 0: case 1: h_nvnProgramInitialize((NVNprogram *)p, NULL); break;
    case 2: h_nvnProgramFinalize((NVNprogram *)p); break;
    case 3: *p = objects[below(OBJECTS)]; break;                     // a copy by value
    case 4: if (below(4) == 0) random_bytes((uint8_t *)&p->magic, 4); else if (below(4) == 0) p->serial = 0; break;   // the memory reused
    case 5: new_section(sections[below(SECTIONS)]); break;           // a control section reused
    case 6: random_bytes(areas[below(AREAS)], 64); break;
    case 7: placed[below(AREAS)] ^= 1; break;
    case 8: pool_over((int)below(AREAS)); break;
    case 10: { uint8_t key[6][8]; random_bytes(key[0], sizeof key); uint8_t ok = (uint8_t)below(64); if (p->serial) KEYS_SET(p, key, ok); break; }   // (a capture's programs have one)
    case 11: ask(p); break;
    case 12: { const prog_t *b = bound[below(16)]; if (b) ask(b); break; }
    case 13: case 14: case 15: case 16: bind(p); break;
    default: {
        shader_data_ext ext[7]; NVNshaderData sd[7]; int n = below(30) ? (int)below(7) : (int)below(2) ? 7 : -1;
        for (int i = 0; i < 7; i++) {
            sd[i].control = below(12) ? sections[below(SECTIONS)] : NULL; sd[i].data = below(12) ? (uintptr_t)areas[below(AREAS)] : 0;
            ext[i] = (shader_data_ext){sd[i].data, sd[i].control, below(3)};
        }
        num((uint64_t)n);
        if (below(3) == 0) num((uint64_t)h_nvnProgramSetShadersExt((NVNprogram *)p, n, ext));
        else if (below(3) == 0 && n >= 0) {
            prog_builder_t b; h_nvnProgramBuilderSetDefaults(&b); h_nvnProgramBuilderSetDevice(&b, NULL); h_nvnProgramBuilderSetShaders(&b, n, sd);
            num((uint64_t)h_nvnProgramInitializeFromBuilder((NVNprogram *)p, &b));
        } else num((uint64_t)h_nvnProgramSetShaders((NVNprogram *)p, n, sd));
        for (int i = 0; i < 6; i++) { num(data_at(p->sd[i].data)); num(section_at(p->sd[i].control)); }
        num(p->serial); num(p->nstage); num(p->magic);
    } }
}

// The arguments: the diagnostics, the bytes of a control section a key leaves out
int main(int argc, char **argv) {
    if (argc < 4) return 1;
    if (atoi(argv[1])) dump = "1", trace = "7";   // the diagnostics
    skip_off = (uint64_t)atoi(argv[2]); skip_len = (uint64_t)atoi(argv[3]);
#ifdef NEW
    rust_switch("DM_NVN_SHDUMP", dump); rust_switch("DM_NVN_PROGTRACE", trace);
    PnNvnProfile profile = {.key_skip_offset = skip_off, .key_skip_length = skip_len}; pn_nvn_profile(&profile);
#endif
    big = malloc(BIG); if (!big) return 1;
    for (size_t i = 0; i < BIG; i++) big[i] = (uint8_t)(i * 2654435761u >> 24);
    for (int i = 0; i < SECTIONS; i++) { new_section(sections[i]); lens(sections[i]); }
    for (int i = 0; i < AREAS; i++) { random_bytes(areas[i], AREA); placed[i] = below(3) != 0; }
    placed[AREAS] = 1; sum = 0xcbf29ce484222325ull;
    // the largest code area, and one byte more
    for (uint32_t code = (1u << 24) - 1; code <= 1u << 24; code++) {
        memcpy(sections[0] + 0x704, &code, 4); memset(sections[0], 0, 8);
        NVNshaderData sd = {(uintptr_t)big, sections[0]};
        h_nvnProgramInitialize((NVNprogram *)&objects[0], NULL); h_nvnProgramSetShaders((NVNprogram *)&objects[0], 1, &sd); ask(&objects[0]);
    }
    printf("largest %016llx\n", (unsigned long long)sum);
    for (int i = 1; i <= STEPS; i++) { step(); if (i % LINE == 0) printf("%d %016llx\n", i, (unsigned long long)sum); }
    // programs without keys, a copy each, until the host keeps no more
    prog_t late = objects[0]; late.magic = PROG_MAGIC; late.nstage = 1; late.serial = 0;
    for (uint32_t i = 1; i <= 400000; i++) { objects[0] = late; bind(&objects[0]); if (i % 40000 == 0) printf("bind %u %016llx\n", i, (unsigned long long)sum); }
    uint64_t changed = 0; for (unsigned i = 0; i < COPIES; i++) changed += copies[i].at && held(copies[i].at) != copies[i].held;
    printf("copies %u, changed %llu\n", ncopies, (unsigned long long)changed);
    printf("binds: %llu of no program, %llu with a copy in the record, %llu with a new one, %llu with one before; keys: %llu made late, %llu ready\n", (unsigned long long)seen[0],
           (unsigned long long)seen[1], (unsigned long long)seen[2], (unsigned long long)seen[3], (unsigned long long)seen[4], (unsigned long long)seen[5]);
    return 0;
}
