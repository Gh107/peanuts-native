// Drive the production sender through a real folder. Only inject failures on <save>.sync.tmp.
#include "../save_sync.h"
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int fail_open, fail_write, fail_close, fail_rename, closes, renames, unlinks, metadata_fd;
static char temp[PATH_MAX], save[PATH_MAX], path[PATH_MAX], dir[] = "/tmp/dm-save-sync-metadata-XXXXXX";
int dm_fs_clone_committed(const char *from, const char *to) { return plat_clone_tree(from, to); }

int __real_open64(const char *, int, ...);
int __wrap_open64(const char *file, int flags, ...) {
    int mode = 0;
    if (flags & O_CREAT) { va_list ap; va_start(ap, flags); mode = va_arg(ap, int); va_end(ap); }
    if (strcmp(file, temp)) return __real_open64(file, flags, mode);
    if (fail_open) { errno = EACCES; return -1; }
    metadata_fd = __real_open64(file, flags, mode);
    return metadata_fd;
}
ssize_t __real_write(int, const void *, size_t);
ssize_t __wrap_write(int fd, const void *buf, size_t n) {
    if (fd == metadata_fd && fail_write) { errno = ENOSPC; return -1; }
    return __real_write(fd, buf, n);
}
int __real_close(int);
int __wrap_close(int fd) {
    int r = __real_close(fd);
    if (fd != metadata_fd) return r;
    closes++;
    if (fail_close) { errno = EIO; return -1; }
    return r;
}
int __real_rename(const char *, const char *);
int __wrap_rename(const char *from, const char *to) {
    if (strcmp(from, temp)) return __real_rename(from, to);
    renames++;
    if (fail_rename) { errno = EROFS; return -1; }
    return __real_rename(from, to);
}
int __real_unlink(const char *);
int __wrap_unlink(const char *file) {
    int r = __real_unlink(file);
    if (strcmp(file, temp)) return r;
    unlinks++;
    errno = EBUSY;
    return r;
}

static int checks, failures;
#define CHECK(c, label) do { checks++; if (!(c)) { failures++; fprintf(stderr, "FAIL: %s (%s)\n", name, label); } } while (0)
static const char old_hash[] = "00000000000000000000000000000000";
static ss_meta meta;
static void run_case(const char *name, int open_error, int write_error, int close_error, int rename_error, int expected) {
    FILE *f = fopen(path, "w");
    if (!f || fprintf(f, "base\t%s\n", old_hash) < 0 || fclose(f)) abort();
    fail_open = open_error; fail_write = write_error; fail_close = close_error; fail_rename = rename_error;
    closes = renames = unlinks = 0; metadata_fd = -1;
    FILE *log = tmpfile(); int saved = dup(2);
    if (!log || saved < 0 || dup2(fileno(log), 2) < 0) abort();
    int sent = save_sync_after_exit(save, "test");
    if (dup2(saved, 2) < 0) abort();
    __real_close(saved);
    CHECK(sent, "cloud file is in step");
    CHECK(closes == !open_error, "every opened file is closed exactly once");
    if (!open_error) CHECK(fcntl(metadata_fd, F_GETFD) == -1 && errno == EBADF, "descriptor closed");
    metadata_fd = -1;
    CHECK(renames == !(open_error || write_error || close_error), "rename only after write and close");
    CHECK(unlinks == (!!expected && !open_error), "clean up failed temporary file");
    char diagnostic[2048] = "", error[40]; rewind(log);
    size_t n = fread(diagnostic, 1, sizeof diagnostic - 1, log); diagnostic[n] = 0; fclose(log);
    snprintf(error, sizeof error, "os error %d)", expected);
    CHECK(expected ? strstr(diagnostic, error) != NULL : !strstr(diagnostic, "[RED]"), "first error preserved");
    CHECK(access(temp, F_OK) == -1 && errno == ENOENT, "no temporary file remains");
    char line[256], hash[33] = ""; f = fopen(path, "r"); if (!f) abort();
    while (fgets(line, sizeof line, f)) if (!strncmp(line, "base\t", 5)) sscanf(line + 5, "%32s", hash);
    fclose(f);
    CHECK(!strcmp(hash, expected ? old_hash : meta.hash), "only successful writes replace the base");
}
int main(void) {
    if (!mkdtemp(dir)) return 1;
    char file[PATH_MAX], cloud[PATH_MAX], bundle[PATH_MAX];
    snprintf(save, sizeof save, "%s/save", dir);
    snprintf(file, sizeof file, "%s/data", save);
    snprintf(path, sizeof path, "%s.sync", save); snprintf(temp, sizeof temp, "%s.tmp", path);
    snprintf(cloud, sizeof cloud, "%s/TEST", dir); snprintf(bundle, sizeof bundle, "%s/save.dmsync", cloud);
    if (mkdir(save, 0700) || mkdir(cloud, 0700) || setenv("DM_SAVE_SYNC", dir, 1)) return 1;
    FILE *f = fopen(file, "w"); if (!f || fputs("data", f) < 0 || fclose(f) || ss_pack(save, "test", bundle, &meta)) return 1;
    run_case("open failure", 1, 0, 0, 0, EACCES);
    run_case("write failure", 0, 1, 0, 0, ENOSPC);
    run_case("write and close failures", 0, 1, 1, 0, ENOSPC);
    run_case("close failure", 0, 0, 1, 0, EIO);
    run_case("rename failure", 0, 0, 0, 1, EROFS);
    run_case("success", 0, 0, 0, 0, 0);
    unlink(path); unlink(file); unlink(bundle); rmdir(cloud); rmdir(save); rmdir(dir);
    printf("save-sync metadata: %d checks, %d failed\n", checks, failures);
    return failures != 0;
}
