#pragma once
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef unsigned char Bytef;
typedef unsigned int uInt;
typedef unsigned long uLong;
typedef uLong uLongf;
#define Z_OK 0
#define Z_STREAM_ERROR (-2)
#define Z_BUF_ERROR (-5)
int compress2(Bytef *dest, uLongf *destLen, const Bytef *source, uLong sourceLen, int level);
uLong compressBound(uLong sourceLen);
uLong crc32(uLong crc, const Bytef *buf, uInt len);
#ifdef __cplusplus
}
#endif
