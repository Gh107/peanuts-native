// Stand-in for the NDK's NdkMediaCodec.h on Linux (t_android_mavc.c implements the calls): only what rt-horizon movie_avc uses
#pragma once
#include <sys/types.h>
#include "NdkMediaFormat.h"
typedef struct AMediaCodec AMediaCodec;
typedef struct { int32_t offset, size; int64_t presentationTimeUs; uint32_t flags; } AMediaCodecBufferInfo;
#define AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM 4
#define AMEDIACODEC_INFO_TRY_AGAIN_LATER (-1)
#define AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED (-2)
#define AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED (-3)
AMediaCodec *AMediaCodec_createDecoderByType(const char *mime);
media_status_t AMediaCodec_configure(AMediaCodec *c, const AMediaFormat *f, void *surface, void *crypto, uint32_t flags);
media_status_t AMediaCodec_start(AMediaCodec *c);
media_status_t AMediaCodec_stop(AMediaCodec *c);
media_status_t AMediaCodec_delete(AMediaCodec *c);
media_status_t AMediaCodec_flush(AMediaCodec *c);
media_status_t AMediaCodec_getName(AMediaCodec *c, char **name);
void AMediaCodec_releaseName(AMediaCodec *c, char *name);
ssize_t AMediaCodec_dequeueInputBuffer(AMediaCodec *c, int64_t timeout_us);
uint8_t *AMediaCodec_getInputBuffer(AMediaCodec *c, size_t i, size_t *size);
media_status_t AMediaCodec_queueInputBuffer(AMediaCodec *c, size_t i, off_t offset, size_t size, uint64_t pts, uint32_t flags);
ssize_t AMediaCodec_dequeueOutputBuffer(AMediaCodec *c, AMediaCodecBufferInfo *info, int64_t timeout_us);
uint8_t *AMediaCodec_getOutputBuffer(AMediaCodec *c, size_t i, size_t *size);
media_status_t AMediaCodec_releaseOutputBuffer(AMediaCodec *c, size_t i, bool render);
AMediaFormat *AMediaCodec_getOutputFormat(AMediaCodec *c);
