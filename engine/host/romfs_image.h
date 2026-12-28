// A RomFS image's index as the host reads it. crates/rt-horizon/src/romfs_image.rs opens a DMROMFS1 file and checks its index.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

typedef struct { uint64_t a, b; uint32_t name; uint16_t nlen; uint8_t type, flags; } __attribute__((packed)) img_ent;   // directory: a = first child, b = children; file: a = offset, b = size
_Static_assert(sizeof(img_ent) == 24, "RomFS image entry layout");
#define IMG_ENT_DAMAGED 1    // in the image: this file failed a hash check when the image was made and was written as read
#define IMG_ENT_REPORTED 2   // in memory only: the host has named this damaged file in its log
// aux / aux_free: a NUP image's own state (nup_image.h: its compressed files and their cache), freed with the image; NULL for a DMROMFS1 image
typedef struct { int fd; uint64_t n, damaged; img_ent *e; const char *names; void *aux; void (*aux_free)(void *); } romfs_img;

// NULL for an incomplete or invalid image (errno EINVAL), an I/O error, or allocation failure. The caller owns the descriptor and index on success.
romfs_img *romfs_image_open(const char *path);
// Any image; NULL is ignored. A shared one (fd -2, engine/peanuts/peanuts_nsp.h) goes whole to its aux_free, which counts its users.
void romfs_image_close(romfs_img *m);
// All of [off, off + size) into buf: 1, or 0 with errno (EINVAL past the file's end).
int romfs_image_read(int fd, void *buf, size_t size, off_t off);
