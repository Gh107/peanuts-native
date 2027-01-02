// SPDX-License-Identifier: GPL-3.0-only
// Exercise the exact mount-list Commit ABI with synthetic files, no guest SDK (fs_host.h; built with --wrap=pwrite,ftruncate).
#include "fs_host.h"
ssize_t __real_pwrite(int, const void *, size_t, off_t);
int __real_ftruncate(int, off_t);

static int fail_write, write_calls;
static pthread_mutex_t io_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t io_cond = PTHREAD_COND_INITIALIZER;
static int block_fd = -1, block_op, block_entered, block_release;
static int blocked_io(int fd, int op) {
    pthread_mutex_lock(&io_lock);
    int blocked = fd == block_fd && op == block_op;
    if (blocked) {
        block_entered = 1; pthread_cond_broadcast(&io_cond);
        while (!block_release) pthread_cond_wait(&io_cond, &io_lock);
    }
    pthread_mutex_unlock(&io_lock);
    return blocked;
}
ssize_t __wrap_pwrite(int fd, const void *buf, size_t n, off_t off) {
    if (blocked_io(fd, 1)) return 0;
    if (fail_write) { if (++write_calls > 10) { fputs("FAIL: retrying a zero-byte write\n", stderr); exit(1); } return 0; }
    return __real_pwrite(fd, buf, n, off);
}
int __wrap_ftruncate(int fd, off_t size) {
    if (blocked_io(fd, 2)) { errno = ENOSPC; return -1; }
    return __real_ftruncate(fd, size);
}
static int checks, fails;
#define CHECK(c, msg) do { checks++; if (!(c)) { fails++; fprintf(stderr, "FAIL: %s\n", msg); } } while (0)
static void put(const char *path, const char *s) {
    FILE *f = fopen(path, "w"); if (!f) { perror(path); exit(2); } fputs(s, f); fclose(f);
}
static int same(const char *path, const char *s) {
    char b[64] = {0}; FILE *f = fopen(path, "r"); if (!f) return 0;
    size_t n = fread(b, 1, sizeof b - 1, f); fclose(f);
    return n == strlen(s) && !memcmp(b, s, n);
}
static Result write_save(const char *path, const char *s) {
    uint64_t h; Result r = h_fs_OpenFile(&h, path, MODE_WRITE); if (r) return r;
    r = h_fs_SetFileSize(h, (int64_t)strlen(s));
    if (!r) r = h_fs_WriteFile(h, 0, s, strlen(s), NULL);
    h_fs_CloseFile(h); return r;
}
static int read_save(const char *path, char *out, size_t n) {
    uint64_t h; size_t got = 0; if (h_fs_OpenFile(&h, path, MODE_READ)) return 0;
    Result r = h_fs_ReadFile(&got, h, 0, out, n - 1); h_fs_CloseFile(h); out[got] = 0; return !r;
}
static pthread_mutex_t first_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t first_cond = PTHREAD_COND_INITIALIZER;
static int first_ready, first_go;
typedef struct { uint64_t h; Result result; } first_io;
static void *first_save_write(void *arg) {
    first_io *io = arg;
    pthread_mutex_lock(&first_lock);
    first_ready++; pthread_cond_broadcast(&first_cond);
    while (!first_go) pthread_cond_wait(&first_cond, &first_lock);
    pthread_mutex_unlock(&first_lock);
    io->result = h_fs_WriteFile(io->h, 0, "new", 3, NULL);
    return NULL;
}
typedef struct { uint64_t h; Result write_result, size_result; } failed_io;
static void *fail_save_io(void *arg) {
    failed_io *io = arg;
    io->write_result = h_fs_WriteFile(io->h, 0, "bad", 3, NULL);
    io->size_result = h_fs_SetFileSize(io->h, -1);
    return NULL;
}
typedef struct { uint64_t h; int op; Result result; } pending_io;
static void *blocked_save_io(void *arg) {
    pending_io *io = arg;
    io->result = io->op == 1 ? h_fs_WriteFile(io->h, 0, "bad", 3, NULL) : h_fs_SetFileSize(io->h, 0);
    return NULL;
}
typedef struct { int list, started, done; Result result; } pending_commit;
static void *commit_during_io(void *arg) {
    pending_commit *commit = arg;
    pthread_mutex_lock(&io_lock);
    commit->started = 1; pthread_cond_broadcast(&io_cond);
    pthread_mutex_unlock(&io_lock);
    const char *aliases[] = {"save", "alias"};
    Result r = commit->list ? h_fs_CommitList(aliases, 2) : h_fs_Commit("save");
    pthread_mutex_lock(&io_lock);
    commit->result = r; commit->done = 1; pthread_cond_broadcast(&io_cond);
    pthread_mutex_unlock(&io_lock);
    return NULL;
}
int main(void) {
    Result (*commit)(const char *const *, int) = h_fs_CommitList;
    const char *one[] = {"save"};
    char root[1024], save[1100], other[1100], path[1200], bpath[1200];
    snprintf(root, sizeof root, "%s/list-commit.XXXXXX", getenv("TMPDIR") ?: "/tmp");
    if (!mkdtemp(root)) return 2;
    snprintf(save, sizeof save, "%s/save", root); mkdir(save, 0755);
    snprintf(path, sizeof path, "%s/a", save); put(path, "old"); set_env("DM_SAVE", save);
    CHECK(h_fs_MountSave("save", NULL) == RES_OK, "mount transactional output");
    // Start the process's first writes together: the save injection settings
    // must be initialized safely even though writes share a read lock.
    first_io first[8] = {0}; pthread_t first_threads[8];
    for (int i = 0; i < 8; i++) {
        CHECK(h_fs_OpenFile(&first[i].h, "save:/a", MODE_WRITE) == RES_OK, "open a concurrent writer");
        if (pthread_create(&first_threads[i], NULL, first_save_write, &first[i])) return 2;
    }
    pthread_mutex_lock(&first_lock);
    while (first_ready < 8) pthread_cond_wait(&first_cond, &first_lock);
    first_go = 1; pthread_cond_broadcast(&first_cond);
    pthread_mutex_unlock(&first_lock);
    for (int i = 0; i < 8; i++) {
        if (pthread_join(first_threads[i], NULL)) return 2;
        CHECK(first[i].result == RES_OK, "concurrent first write succeeds");
        h_fs_CloseFile(first[i].h);
    }
    CHECK(same(path, "old"), "writes remain uncommitted");
    uint64_t n = pn_test_fs_commits();
    CHECK(commit(one, 1) == RES_OK && same(path, "new"), "one-element list commits actual file bytes");
    CHECK(pn_test_fs_commits() == n + 1, "one transaction");
    pn_test_fs_restart(); // Simulate a fresh mount after process restart.
    CHECK(h_fs_MountSave("save", NULL) == RES_OK, "remount committed data");
    char got[64]; CHECK(read_save("save:/a", got, sizeof got) && !strcmp(got, "new"), "committed bytes survive remount");
    fail_write = 1; write_calls = 0;
    CHECK(write_save("save:/a", "bad") == RES_FAIL, "inject a failed write"); fail_write = 0;
    n = pn_test_fs_commits(); int nf = g_nfail;
    CHECK(commit(one, 1) != RES_OK && same(path, "new"), "poisoned list commit fails without publishing bad bytes");
    CHECK(pn_test_fs_commits() == n && g_nfail == nf + 1, "refused transaction not counted; front end notified");
    CHECK(write_save("save:/a", "good") == RES_OK && commit(one, 1) == RES_OK && same(path, "good"), "next clean transaction succeeds");
    CHECK(h_fs_DeleteDirRec("save:/") == 0x2f1e02 && read_save("save:/a", got, sizeof got) && !strcmp(got, "good"), "the save's root is not deleted, nor anything in it");
    CHECK(h_fs_CleanDirRec("save:/") == RES_OK && !read_save("save:/a", got, sizeof got) && same(path, "good"), "CleanDirectoryRecursively empties it; the committed save is whole until the Commit");
    CHECK(h_fs_CreateFile("save:/a", 0) == RES_OK && write_save("save:/a", "afresh") == RES_OK && commit(one, 1) == RES_OK && same(path, "afresh"), "a save is written and committed after its root was emptied");
    CHECK(write_save("save:/a", "pending0") == RES_OK, "stage a write before the alias is mounted");
    CHECK(h_fs_MountSave("alias", NULL) == RES_OK, "mount an alias of the same host transaction");
    CHECK(read_save("alias:/a", got, sizeof got) && !strcmp(got, "pending0") && same(path, "afresh"), "the alias shares the pending write instead of recloning over it");
    const char *aliases[] = {"save", "alias", "save"};
    CHECK(write_save("alias:/a", "alias-new") == RES_OK, "write through alias"); n = pn_test_fs_commits();
    // a stuck Android journal. Both names must refuse the commit, with one warning between them.
    snprintf(bpath, sizeof bpath, "%s.pend2", save); put(bpath, "blocked");
    FILE *log = tmpfile(); int saved = dup(STDERR_FILENO);
    if (!log || saved < 0 || dup2(fileno(log), STDERR_FILENO) < 0) return 2;
    Result blocked = h_fs_Commit("alias"), retry = commit(one, 1);
    fflush(stderr);
    if (dup2(saved, STDERR_FILENO) < 0) return 2;
    close(saved); rewind(log);
    int warnings = 0; char line[2048];
    while (fgets(line, sizeof line, log)) if (strstr(line, "earlier commit's journal")) warnings++;
    fclose(log);
    CHECK(blocked != RES_OK && retry != RES_OK && same(path, "afresh"), "both retries keep the committed version");
    CHECK(warnings == 1, "one journal warning across both names");
    unlink(bpath);
    CHECK(commit(aliases, 3) == RES_OK && same(path, "alias-new"), "aliases sharing one backing transaction commit together");
    CHECK(pn_test_fs_commits() == n + 1, "duplicates do not commit twice");
    fail_write = 1; write_calls = 0;
    CHECK(write_save("alias:/a", "alias-bad") == RES_FAIL, "failed write through an alias poisons its backing transaction");
    fail_write = 0;
    CHECK(h_fs_Commit("save") != RES_OK && same(path, "alias-new"), "committing through the primary name observes the alias failure");
    CHECK(write_save("save:/a", "post-alias") == RES_OK && h_fs_Commit("alias") == RES_OK && same(path, "post-alias"), "the clean transaction after alias recovery commits normally");
    CHECK(write_save("save:/a", "pending") == RES_OK, "stage bytes before validation tests"); n = pn_test_fs_commits();
    const char *unknown[] = {"save", "absent"}, *null_name[] = {"save", NULL};
    CHECK(commit(unknown, 2) != RES_OK && same(path, "post-alias"), "unknown name rejects the whole request before any commit");
    CHECK(commit(null_name, 2) != RES_OK, "null name rejected");
    CHECK(commit(NULL, 1) != RES_OK && commit(one, -1) != RES_OK && commit(one, MAX_MOUNT + 1) != RES_OK, "invalid pointer/count combinations rejected");
    CHECK(commit(NULL, 0) == RES_OK, "empty list is a no-op");
    set_env("DM_ROMFS_PROGRAM_1", root); CHECK(h_fs_MountRomIdx("rom", 1, NULL, 0) == RES_OK, "mount non-save input"); const char *non_save[] = {"save", "rom"};
    CHECK(commit(non_save, 2) != RES_OK && same(path, "post-alias"), "read-only mount cannot produce partial success");
    CHECK(pn_test_fs_commits() == n, "rejected/empty lists do not publish");
    if (geteuid() != 0) {
        CHECK(chmod(root, 0500) == 0, "refuse creation of commit snapshot");
        Result denied = commit(one, 1); chmod(root, 0700);
        CHECK(denied != RES_OK && same(path, "post-alias") && pn_test_fs_commits() == n, "clone failure propagates; committed data unchanged");
        CHECK(commit(one, 1) == RES_OK && same(path, "pending"), "retry after snapshot failure commits the same staged bytes");
    } else puts("SKIP permission failure injection when running as root");
    snprintf(bpath, sizeof bpath, "%s/temp", root); set_env("DM_TEMP", bpath);
    CHECK(h_fs_MountCache("cache", 0) == RES_OK, "mount cache storage (writable, no host transaction)");
    const char *with_cache[] = {"save", "cache"}, *cache_only[] = {"cache"};
    CHECK(write_save("save:/a", "with-cache") == RES_OK, "stage bytes beside cache storage"); n = pn_test_fs_commits();
    CHECK(commit(with_cache, 2) == RES_OK && same(path, "with-cache") && pn_test_fs_commits() == n + 1, "save + cache storage commits the save once");
    CHECK(commit(cache_only, 1) == RES_OK && pn_test_fs_commits() == n + 1, "cache storage alone is a no-op, as the single-name Commit");
    snprintf(other, sizeof other, "%s/other", root); mkdir(other, 0755);
    snprintf(bpath, sizeof bpath, "%s/a", other); put(bpath, "old-B"); set_env("DM_SAVE", other);
    CHECK(h_fs_MountSave("other", NULL) == RES_OK, "mount independent transaction");

    // A failed write truncates A's working file first. Committing B must not
    // consume A's failure state, regardless of which independent save commits first.
    fail_write = 1; write_calls = 0;
    CHECK(write_save("save:/a", "bad") == RES_FAIL, "inject a failed write after truncating save A");
    fail_write = 0;
    CHECK(write_save("other:/a", "clean-B") == RES_OK, "write save B cleanly after A fails");
    n = pn_test_fs_commits(); nf = g_nfail;
    CHECK(h_fs_Commit("other") == RES_OK && same(bpath, "clean-B") && same(path, "with-cache"), "B commits independently while A is poisoned");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf, "B commit is counted without reporting A's failure");
    CHECK(h_fs_Commit("save") != RES_OK && same(path, "with-cache") && same(bpath, "clean-B"), "A commit is refused and its old committed bytes survive");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf + 1, "only A's failed commit is refused and reported");

    fail_write = 1; write_calls = 0;
    CHECK(write_save("other:/a", "bad") == RES_FAIL, "inject a failed write after truncating save B");
    fail_write = 0;
    CHECK(write_save("save:/a", "clean-A") == RES_OK, "write save A cleanly after B fails");
    n = pn_test_fs_commits(); nf = g_nfail;
    CHECK(h_fs_Commit("save") == RES_OK && same(path, "clean-A") && same(bpath, "clean-B"), "A commits independently while B is poisoned");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf, "A commit does not consume B's failure state");
    CHECK(h_fs_Commit("other") != RES_OK && same(path, "clean-A") && same(bpath, "clean-B"), "B commit is refused and preserves its old committed bytes");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf + 1, "only B's failed commit is refused and reported");

    CHECK(h_fs_CreateFile("other:/rename-source", 0) == RES_OK, "create a file for save-B rename failure coverage");
    set_env("DM_TEST_FS_FAILAT", "guestname:1,renameback:1");
    CHECK(h_fs_RenameFile("other:/rename-source", "other:/rename-target") != RES_OK, "inject metadata and rollback failures while renaming in save B");
    set_env("DM_TEST_FS_FAILAT", NULL);
    n = pn_test_fs_commits(); nf = g_nfail;
    CHECK(h_fs_Commit("save") == RES_OK && same(path, "clean-A"), "rename failure in B does not poison save A");
    CHECK(h_fs_Commit("other") != RES_OK && same(bpath, "clean-B"), "rename failure poisons the affected save B");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf + 1, "only B's rename-damaged transaction is refused");

    const char *multi[] = {"save", "other"}; n = pn_test_fs_commits();
    CHECK(commit(multi, 2) != RES_OK, "independent multi-save atomic commit explicitly unsupported");
    CHECK(same(path, "clean-A") && same(bpath, "clean-B") && pn_test_fs_commits() == n, "unsupported request publishes neither transaction");

    // No synchronization between mounting and failed fd I/O: the TSan target
    // must catch any access to the mutable mount count from the failure path.
    failed_io io = {0};
    CHECK(h_fs_OpenFile(&io.h, "other:/a", MODE_WRITE) == RES_OK, "open B before concurrent mount");
    CHECK(h_fs_SetFileSize(io.h, 3) == RES_OK, "truncate B before concurrent failure");
    fail_write = 1; write_calls = 0;
    pthread_t writer;
    if (pthread_create(&writer, NULL, fail_save_io, &io)) return 2;
    CHECK(h_fs_MountSave("other-alias", NULL) == RES_OK, "mount an alias while B's fd I/O fails");
    if (pthread_join(writer, NULL)) return 2;
    fail_write = 0;
    h_fs_CloseFile(io.h);
    CHECK(io.write_result == RES_FAIL && io.size_result == RES_FAIL, "both fd failure paths ran");
    CHECK(write_save("save:/a", "after-race") == RES_OK, "stage a clean independent save");
    n = pn_test_fs_commits(); nf = g_nfail;
    CHECK(h_fs_Commit("save") == RES_OK && same(path, "after-race"), "concurrent mount and B failure leave A committable");
    CHECK(h_fs_Commit("other-alias") != RES_OK && same(bpath, "clean-B"), "new alias refuses B's damaged data");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf + 1, "only B's failure is reported");
    CHECK(write_save("other:/a", "recovered") == RES_OK && h_fs_Commit("other") == RES_OK && same(bpath, "recovered"), "B can save after recovery");

    // A failed recovery clone must keep A tainted without preventing B's save.
    fail_write = 1; write_calls = 0;
    CHECK(write_save("save:/a", "bad") == RES_FAIL, "damage A before recovery failure");
    fail_write = 0;
    set_env("DM_TEST_FS_FAILAT", "reclone:1");
    n = pn_test_fs_commits(); nf = g_nfail;
    CHECK(h_fs_Commit("alias") != RES_OK && same(path, "after-race"), "failed recovery leaves A's committed data intact");
    set_env("DM_TEST_FS_FAILAT", NULL);
    CHECK(write_save("other:/a", "after-reclone") == RES_OK && h_fs_Commit("other") == RES_OK && same(bpath, "after-reclone"), "B commits while A still needs recovery");
    CHECK(h_fs_Commit("save") != RES_OK && same(path, "after-race"), "A stays tainted until recovery succeeds");
    CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf + 2, "only A's two refused commits report failures");
    CHECK(write_save("save:/a", "restored-A") == RES_OK && h_fs_Commit("save") == RES_OK && same(path, "restored-A"), "A saves normally after the recovery retry");

    // Hold an alias's fd I/O inside the host syscall. B can still commit, but
    // either Commit ABI for A must wait and observe the eventual I/O failure.
    for (int op = 1; op <= 2; op++) {
        pending_io io = {.op = op}; pending_commit committing = {.list = op == 1};
        CHECK(h_fs_OpenFile(&io.h, "alias:/a", MODE_WRITE) == RES_OK, "open alias for overlapping I/O");
        CHECK(h_fs_SetFileSize(io.h, 3) == RES_OK, "truncate A before overlapping I/O");
        pthread_mutex_lock(&io_lock);
        block_fd = (int)FH_IN(io.h); block_op = op; block_entered = block_release = 0;
        pthread_mutex_unlock(&io_lock);
        pthread_t writer, committer;
        if (pthread_create(&writer, NULL, blocked_save_io, &io)) return 2;
        pthread_mutex_lock(&io_lock);
        while (!block_entered) pthread_cond_wait(&io_cond, &io_lock);
        pthread_mutex_unlock(&io_lock);
        n = pn_test_fs_commits(); nf = g_nfail;
        CHECK(write_save("other:/a", "during-io") == RES_OK && h_fs_Commit("other") == RES_OK && same(bpath, "during-io"), "B commits while A's fd I/O is in flight");
        if (pthread_create(&committer, NULL, commit_during_io, &committing)) return 2;
        pthread_mutex_lock(&io_lock);
        while (!committing.started) pthread_cond_wait(&io_cond, &io_lock);
        struct timespec deadline; clock_gettime(CLOCK_REALTIME, &deadline);
        deadline.tv_nsec += 50000000;
        if (deadline.tv_nsec >= 1000000000) { deadline.tv_sec++; deadline.tv_nsec -= 1000000000; }
        int wait_error = 0;
        while (!committing.done && !wait_error) wait_error = pthread_cond_timedwait(&io_cond, &io_lock, &deadline);
        CHECK(!committing.done && wait_error == ETIMEDOUT, "A's commit waits for its in-flight fd I/O");
        block_release = 1; pthread_cond_broadcast(&io_cond);
        pthread_mutex_unlock(&io_lock);
        if (pthread_join(writer, NULL) || pthread_join(committer, NULL)) return 2;
        h_fs_CloseFile(io.h);
        pthread_mutex_lock(&io_lock); block_fd = -1; pthread_mutex_unlock(&io_lock);
        CHECK(io.result == RES_FAIL && committing.result == RES_FAIL && same(path, "restored-A"), "A refuses the overlapping failed I/O and preserves its committed bytes");
        CHECK(pn_test_fs_commits() == n + 1 && g_nfail == nf + 1, "only B publishes and only A reports a failure");
    }
    {   // Closed, out-of-range aliasing, and double-closed handles must fail cleanly without touching live fds.
        uint64_t h = 0;
        CHECK(h_fs_OpenFile(&h, "other:/a", MODE_READ | MODE_WRITE) == RES_OK, "open handle for bad-handle checks");
        uint64_t alias = h + (65536ULL << 4);
        CHECK(h_fs_WriteFile(alias, 0, "bad", 3, NULL) == RES_FAIL, "aliased out-of-range write fails");
        CHECK(h_fs_SetFileSize(alias, 0) == RES_FAIL, "aliased out-of-range set_size fails");
        h_fs_CloseFile(alias);
        CHECK(h_fs_WriteFile(h, 0, "ok", 2, NULL) == RES_OK, "aliased close leaves live handle open");
        CHECK(h_fs_SetFileSize(h, 2) == RES_OK, "live handle set_size after aliased close");
        int raw_fd = (int)FH_IN(h);
        h_fs_CloseFile(h);
        CHECK(h_fs_WriteFile(h, 0, "x", 1, NULL) == RES_FAIL, "closed handle write fails");
        CHECK(h_fs_SetFileSize(h, 0) == RES_FAIL, "closed handle set_size fails");
        int dup_fd = open(bpath, O_RDONLY);
        if (dup_fd == raw_fd) {
            h_fs_CloseFile(h);
            struct stat st;
            CHECK(fstat(dup_fd, &st) == 0, "double-close does not close recycled fd");
        }
        if (dup_fd >= 0) close(dup_fd);
    }
    swap_rm_tree(root);
    printf("list Commit: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
