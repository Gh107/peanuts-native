// The mod host table's log callback (dm_mod.h). The rest is crates/rt-horizon/src/mods.rs: a variadic function cannot be defined in Rust at the workspace's MSRV
#include "dm_mod.h"
#include <stdarg.h>
#include <stdio.h>
void dm_mod_log(const char *fmt, ...);
void dm_mod_log(const char *fmt, ...) {
    va_list a; va_start(a, fmt);
    flockfile(stderr); fputs("[dm] ", stderr); vfprintf(stderr, fmt, a); fputc('\n', stderr); funlockfile(stderr);
    va_end(a);
}
