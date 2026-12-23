// Records of every op with all lengths and any content, walked with functions that change what they are given or refuse it, and files of chunks. The arguments: a seed, how many
// records, where a file may go
static uint8_t *base; static uint64_t refusals, visited; static unsigned refuse;
static int answer(void) { visited++; int no = refuse && below(refuse) == 0; refusals += (uint64_t)no; return !no; }
static int addr(void *ctx, uint64_t *field, uint64_t len, int writable) { num((uint64_t)((uint8_t *)field - base)); num(len); num(writable != 0); num((uint64_t)(uintptr_t)ctx); int ok = answer(); *field ^= 0xCA00000000000000ull | len; return ok; }
static int obj(void *ctx, int kind, uint64_t *field, uint8_t *payload, uint32_t size) {
    num((uint64_t)((uint8_t *)field - base)); num((uint64_t)kind); num(payload == base); num(size); num((uint64_t)(uintptr_t)ctx); int ok = answer(); *field = cap_obj(kind, *field & 0xffff); return ok;
}
static const cap_ops ops = {addr, obj};
static void bytes_of(const uint8_t *p, size_t n) { for (size_t i = 0; i < n; i++) sum = (sum ^ p[i]) * 0x100000001b3ull; }
int main(int argc, char **argv) {
    if (argc < 4) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; int records = atoi(argv[2]);
    static uint64_t payload[80]; base = (uint8_t *)payload; uint64_t walked = 0;
    for (int i = 0; i < records; i++) {
        uint32_t op = (uint32_t)below(OP_COUNT_ + 2), size = (uint32_t)(below(20) ? 8 * (1 + below(80)) : below(8)); refuse = (unsigned)below(6);
        for (int k = 0; k < 80; k++) payload[k] = below(3) ? below(40) << 32 | below(20) : below(4) ? below(1ull << 47) : ~0ull << below(64);
        int ok = cap_rec_fields(op, base, size, &ops, (void *)(uintptr_t)below(9)); num((uint64_t)(ok != 0)); walked += (uint64_t)(ok != 0); bytes_of(base, sizeof payload);
        if (i % 8 == 0) { tex_t *t = (tex_t *)payload; num((uint64_t)(cap_tex_fields(t, &ops, NULL) != 0)); bytes_of(base, sizeof payload); }
    }
    bytes_of((const uint8_t *)cap_layout(), strlen(cap_layout()));
    // files: chunks of all sizes, content gathered piece by piece
    uint64_t total = 0; static uint8_t data[70000]; for (size_t i = 0; i < sizeof data; i++) data[i] = (uint8_t)below(256);
    for (int f = 0; f < 20; f++) {
        cap_writer w; if (!cap_open(&w, argv[3])) return 1;
        cap_buf b = {0};
        for (uint32_t c = 0, n = (uint32_t)below(40); c < n; c++) {
            size_t len = below(3) ? below(300) : below(sizeof data);
            if (below(2)) put_parts(&w, (uint32_t)below(1ull << 32), c, data, len, 1 + below(5000));
            else { if (below(4)) b.n = 0; for (unsigned k = (unsigned)below(6); k > 0; k--) cap_buf_put(&b, data + below(1000), below(4) ? below(500) : below(60000)); cap_put(&w, (uint32_t)below(1ull << 32), c, b.p, b.n, 0); }
        }
        num(w.raw); cap_buf_free(&b); num(b.p == NULL && !b.n); num((uint64_t)(cap_close(&w) != 0)); num((uint64_t)(cap_close(&w) != 0));
        FILE *in = fopen(argv[3], "rb"); if (!in) return 1; int ch; uint64_t n = 0; while ((ch = fgetc(in)) != EOF) { uint8_t c = (uint8_t)ch; bytes_of(&c, 1); n++; } fclose(in); total += n; num(n);
    }
    cap_writer none; num((uint64_t)(cap_open(&none, "/no/such/folder/x") != 0));
    printf("%llu of %d records walked, %llu fields, %llu refused, %llu bytes of files\nsum %016llx\n", (unsigned long long)walked, records, (unsigned long long)visited, (unsigned long long)refusals, (unsigned long long)total, (unsigned long long)sum);
    return 0;
}
