// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Put before a test's own includes (-include): what the test calls by the importer's names is the Rust importer (rust_api.c, crates/nx-romfs with its feature
// c-tests). The names the fixtures use to write and read dumps (nx_aes_*, nx_container_*, ...) stay those of the C in archive/c-reference.
#ifndef RUST_API_H
#define RUST_API_H
#define nximport_keys rs_nximport_keys
#define nximport_probe rs_nximport_probe
#define nximport_probe_all rs_nximport_probe_all
#define nximport_icon rs_nximport_icon
#define nximport_write_nup rs_nximport_write_nup
#define nximport_write_nup_take rs_nximport_write_nup_take
#define nximport_set_threads rs_nximport_set_threads
#define nximport_set_keep_base rs_nximport_set_keep_base
#define nximport_set_program rs_nximport_set_program
#define nximport_cancel rs_nximport_cancel
#define nximport_firmware_fonts rs_nximport_firmware_fonts
#define nximport_verify_nup rs_nximport_verify_nup
#define nximport_nup_extract rs_nximport_nup_extract
#define nximport_extract_exefs rs_nximport_extract_exefs
#define nximport_romfs_open rs_nximport_romfs_open
#define nximport_romfs_close rs_nximport_romfs_close
#define nximport_romfs_count rs_nximport_romfs_count
#define nximport_romfs_entries rs_nximport_romfs_entries
#define nximport_romfs_names rs_nximport_romfs_names
#define nximport_romfs_find rs_nximport_romfs_find
#define nximport_romfs_read rs_nximport_romfs_read
#define nximport_romfs_read_file rs_nximport_romfs_read_file
#define nximport_last_error rs_nximport_last_error
#include "nximport.h"

// the steps the importer takes on the disk (crates/archives/src/import/disk.rs, Step)
enum { ST_WRITE = 1, ST_TRUNCATE, ST_SYNC, ST_RENAME, ST_REMOVE, ST_MKDIR, ST_RMDIR, ST_CREATE, ST_LIST, ST_LISTED, ST_LOOK, ST_WRITE_REMOVED, ST_OPEN };
// Asked before each: 0 go on, -1 leave an entry of a listing out or do not wait for a sync, else the errno it fails with
void nx_test_disk_hook(int (*f)(int step, const char *path));
// 0: the writer's slot, 1: how much is written between two entries in an import's log; 0 bytes: as they are
void nx_test_tune(int which, uint64_t bytes);
// what the last import found of an earlier one: 0 how many files, 1 how many bytes of the next
uint64_t nx_test_kept(int which);
// a file that was removed while open takes no writes, as on some phones (issue #829)
void rs_removed_refuses_writes(int on);
#endif
