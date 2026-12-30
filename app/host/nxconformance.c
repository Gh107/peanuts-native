// nxconformance: standalone graphics/HAL conformance runner on the phone, run from adb shell with libnxhost.so beside it.
// Everything is in the host library (crates/rt-vk-backend/src/diag/host/conformance.rs, nxhost_conformance_run); this is only its entry point.
#include <ctype.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
const char *nxhost_env_get(const char *key);
int nxhost_conformance_run(const char *filter, const char *out_json_path,
                           int force_shadow, int force_bcn_fallback, int force_no_null_desc);
// Matches the HAL's parse_c_bool (crates/rt-config/src/parse.rs): the first
// comma-separated token is trimmed; "1"/"true"/"on"/"yes" are true and
// "0"/"false"/"off"/"no" are false, case-insensitively; otherwise a finite f64
// other than 0.0 is true. Rust's f64 parser rejects hexadecimal and binary
// literals, so reject them here too. Unset, empty or unparsable values are false.
static int env_flag(const char *name) {
    const char *v = nxhost_env_get(name);
    if (!v) return 0;
    const char *end = strchr(v, ',');
    if (!end) end = v + strlen(v);
    while (v < end && isspace((unsigned char)*v)) v++;
    while (end > v && isspace((unsigned char)end[-1])) end--;
    size_t n = (size_t)(end - v);
    if (n == 0) return 0;
    char tok[128];
    if (n >= sizeof(tok)) n = sizeof(tok) - 1;
    for (size_t i = 0; i < n; i++) tok[i] = (char)tolower((unsigned char)v[i]);
    tok[n] = '\0';
    if (!strcmp(tok, "1") || !strcmp(tok, "true") || !strcmp(tok, "on") || !strcmp(tok, "yes"))
        return 1;
    if (!strcmp(tok, "0") || !strcmp(tok, "false") || !strcmp(tok, "off") || !strcmp(tok, "no"))
        return 0;
    const char *s = tok;
    if (*s == '+' || *s == '-') s++;
    if (((s[0] == '0') && (s[1] == 'x' || s[1] == 'X' || s[1] == 'b' || s[1] == 'B')))
        return 0;
    char *num_end = 0;
    double d = strtod(tok, &num_end);
    if (num_end == tok || *num_end != '\0' || !isfinite(d) || d == 0.0) return 0;
    return 1;
}
int main(int argc, char **argv) {
    const char *filter = 0, *out = 0;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--filter") && i + 1 < argc) filter = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out = argv[++i];
        else if (!filter && argv[i][0] != '-') filter = argv[i];
    }
    return nxhost_conformance_run(filter, out,
                                  env_flag("DM_VK_FORCE_SHADOW"),
                                  env_flag("DM_VK_FORCE_BCN_FALLBACK"),
                                  env_flag("DM_VK_FORCE_NO_NULL_DESC"));
}
