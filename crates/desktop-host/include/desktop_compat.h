#pragma once
#include <stddef.h>
#if defined(__has_include)
#if __has_include(<features.h>)
#include <features.h>
#endif
#endif

// The replay's capture path uses strlcpy, which glibc only provides from 2.38 on.
// On older glibc (Debian 12, Ubuntu 22.04) supply the same bounded copy here.
#if !defined(__GLIBC__) || (__GLIBC__ == 2 && __GLIBC_MINOR__ < 38)
#include <string.h>
static inline size_t strlcpy(char *dst, const char *src, size_t size) {
    size_t n = strlen(src);
    if (size) {
        size_t k = n < size - 1 ? n : size - 1;
        memcpy(dst, src, k);
        dst[k] = '\0';
    }
    return n;
}
#endif
