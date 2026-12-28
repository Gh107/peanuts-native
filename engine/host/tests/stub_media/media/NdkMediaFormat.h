// Stand-in for the NDK's NdkMediaFormat.h on Linux (t_android_mavc.c implements the calls): only what rt-horizon movie_avc uses
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
typedef int media_status_t;
#define AMEDIA_OK 0
typedef struct AMediaFormat AMediaFormat;
#define AMEDIAFORMAT_KEY_MIME "mime"
#define AMEDIAFORMAT_KEY_WIDTH "width"
#define AMEDIAFORMAT_KEY_HEIGHT "height"
#define AMEDIAFORMAT_KEY_COLOR_FORMAT "color-format"
#define AMEDIAFORMAT_KEY_MAX_INPUT_SIZE "max-input-size"
#define AMEDIAFORMAT_KEY_STRIDE "stride"
#define AMEDIAFORMAT_KEY_SLICE_HEIGHT "slice-height"
#define AMEDIAFORMAT_KEY_DISPLAY_CROP "crop"
#define AMEDIAFORMAT_KEY_COLOR_STANDARD "color-standard"
#define AMEDIAFORMAT_KEY_COLOR_RANGE "color-range"
AMediaFormat *AMediaFormat_new(void);
media_status_t AMediaFormat_delete(AMediaFormat *f);
void AMediaFormat_setString(AMediaFormat *f, const char *k, const char *v);
void AMediaFormat_setInt32(AMediaFormat *f, const char *k, int32_t v);
void AMediaFormat_setBuffer(AMediaFormat *f, const char *k, const void *d, size_t n);
bool AMediaFormat_getInt32(AMediaFormat *f, const char *k, int32_t *v);
bool AMediaFormat_getRect(AMediaFormat *f, const char *k, int32_t *l, int32_t *t, int32_t *r, int32_t *b);
