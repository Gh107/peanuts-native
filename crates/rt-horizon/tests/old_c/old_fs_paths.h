// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_fs.c's path functions before their rules moved to rt-horizon (fs_paths.rs), as they were, without the comments. compare_fs_paths.c runs them beside the new ones.
static int old_norm_rest(const char *rest, char *out, size_t n);
static const char *old_fwd_slashes(const char *p, char *buf, size_t n) {
    if (!p || !strchr(p, '\\') || strlen(p) >= n) return p;
    size_t i = 0; for (; p[i]; i++) buf[i] = p[i] == '\\' ? '/' : p[i];
    buf[i] = 0; return buf;
}
static int old_img_path_ex(const char *p, int *mi, int64_t *k, int hold_ref, int *si_out, uint16_t *gen_out) {
    PATH_LOCK(); char fwd[1024]; p = old_fwd_slashes(p, fwd, sizeof fwd); const char *c = p ? strchr(p, ':') : NULL; if (!c || c == p) return 0;
    size_t ln = c - p;
    for (int i = 0; i < g_nmnt; i++) {
        if (strlen(g_mnt[i].name) != ln || strncmp(g_mnt[i].name, p, ln)) continue;
        if (!g_mnt[i].img) return 0;
        char normed[1024]; const char *rest = c + 1; *mi = i;
        if (strstr(rest, "/.")) { if (!old_norm_rest(rest, normed, sizeof normed)) { *k = -1; return 1; } rest = normed; }
        char ov[1024]; if (g_mnt[i].overlay[0] && rom_overlay_path(&g_mnt[i], rest, ov, sizeof ov)) return 0;
        *k = img_find(g_mnt[i].img, rest);
        if (hold_ref && *k >= 0) {
            int si = g_mnt[i].img_slot;
            img_locks_ensure();
            pthread_mutex_lock(&g_img_lock[si]);
            atomic_fetch_add(&g_imgs[si].refs, 1);
            if (si_out) *si_out = si;
            if (gen_out) *gen_out = g_imgs[si].gen;
            pthread_mutex_unlock(&g_img_lock[si]);
        }
        return 1;
    }
    return 0;
}
static int old_root_path(const char *root, const char *rest, char *out, size_t n, int ro) {
    strlcpy(out, root, n);
    while (*rest) {
        while (*rest == '/') rest++;
        if (!*rest) break;
        const char *end = strchr(rest, '/'); if (!end) end = rest + strlen(rest);
        size_t k = end - rest; char part[0x301];
        if (k >= sizeof part) { errno = ENAMETOOLONG; return 0; }
        memcpy(part, rest, k); part[k] = 0;
        if (!strcmp(part, "..")) { errno = ENOENT; return 0; }
        if (strcmp(part, ".") && !path_component(out, n, part, 0, ro)) return 0;
        rest = end;
    }
    return 1;
}
static int old_norm_rest(const char *rest, char *out, size_t n) {
    size_t len = 0; out[0] = 0;
    while (*rest) {
        while (*rest == '/') rest++;
        if (!*rest) break;
        const char *end = strchr(rest, '/'); if (!end) end = rest + strlen(rest);
        size_t k = end - rest;
        if (k == 2 && rest[0] == '.' && rest[1] == '.') {
            if (!len) { errno = ENOENT; return 0; }
            while (len && out[len - 1] != '/') len--;
            if (len) len--;
            out[len] = 0;
        } else if (!(k == 1 && rest[0] == '.')) {
            if (len + 1 + k + 1 > n) { errno = ENAMETOOLONG; return 0; }
            out[len++] = '/'; memcpy(out + len, rest, k); len += k; out[len] = 0;
        }
        rest = end;
    }
    return 1;
}
static int old_host_path_ex(const char *p, char *out, size_t n, int *ro, int create) {
    char fwd[1024]; p = old_fwd_slashes(p, fwd, sizeof fwd); const char *c = strchr(p, ':');
    if (!c || c == p) { errno = ENOENT; return 0; }
    size_t ln = c - p;
    for (int i = 0; i < g_nmnt; i++) {
        if (strlen(g_mnt[i].name) != ln || strncmp(g_mnt[i].name, p, ln)) continue;
        if (ro) *ro = g_mnt[i].ro;
        char normed[1024]; const char *rest = c + 1;
        if (strstr(rest, "/.")) { if (!old_norm_rest(rest, normed, sizeof normed)) return 0; rest = normed; }
        if (g_mnt[i].overlay[0] && (!create || (create == 2 && g_mnt[i].ro))) return rom_overlay_path(&g_mnt[i], rest, out, n);
        strlcpy(out, g_mnt[i].dir, n);
        while (*rest) {
            while (*rest == '/') rest++;
            if (!*rest) break;
            const char *end = strchr(rest, '/'); if (!end) end = rest + strlen(rest);
            size_t k = end - rest; char part[0x301];
            if (k >= sizeof part) { errno = ENAMETOOLONG; return 0; }
            memcpy(part, rest, k); part[k] = 0;
            if (!strcmp(part, "..")) { errno = ENOENT; return 0; }
            const char *next = end; while (*next == '/') next++;
            if (strcmp(part, ".") && !path_component(out, n, part, create == 1 && !*next, g_mnt[i].ro)) return 0;
            rest = end;
        }
        return 1;
    }
    errno = ENOENT; return 0;
}
static int old_is_save_mount_n(const char *p, size_t ln) {
    if (!p || !ln) return 0;
    PATH_LOCK();
    for (int i = 0; i < g_nmnt; i++) {
        if (g_mnt[i].save && strlen(g_mnt[i].name) == ln && !strncmp(g_mnt[i].name, p, ln)) return 1;
    }
    return 0;
}
static int old_is_save_path(const char *p) {
    if (!p) return 0;
    const char *c = strchr(p, ':');
    return c ? old_is_save_mount_n(p, (size_t)(c - p)) : 0;
}
static int old_set_guest_name(const char *hp, const char *path) {
    char fwd[1024]; path = old_fwd_slashes(path, fwd, sizeof fwd);
    const char *end = path + strlen(path); while (end > path && end[-1] == '/') end--;
    const char *start = end; while (start > path && start[-1] != '/' && start[-1] != ':') start--;
    char guest[0x301]; size_t k = end - start;
    if (k >= sizeof guest) { errno = ENAMETOOLONG; return -1; }
    memcpy(guest, start, k); guest[k] = 0;
    const char *physical = strrchr(hp, '/') + 1;
    if (strcmp(physical, guest)) return plat_setxattr(hp, FS_GUEST_NAME, guest, strlen(guest));
    if (!plat_removexattr(hp, FS_GUEST_NAME) || errno == PLAT_ENOATTR) return 0;
    return -1;
}
static size_t old_romfs_buckets(size_t n) {
    if (n < 3) return 3;
    if (n < 19) return n | 1;
    while (!(n % 2 && n % 3 && n % 5 && n % 7 && n % 11 && n % 13 && n % 17)) n++;
    return n;
}
static size_t old_entry(int file, size_t nlen) { size_t name = (nlen + 3) & ~(size_t)3; return (file ? 0x20 : 0x18) + name; }
static size_t old_work_size(size_t ndir, size_t dbytes, size_t nfile, size_t fbytes) { return 4 * old_romfs_buckets(ndir) + dbytes + 4 * old_romfs_buckets(nfile) + fbytes; }
