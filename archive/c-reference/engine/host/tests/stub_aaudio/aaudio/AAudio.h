// a Peanuts test file (the feeder ring in hle_audio.c, DM_AUDIO_FEED)
// Stand-in for the NDK's <aaudio/AAudio.h> so t_audio_feed.c can build hle_audio.c's Android output path on Linux: the types and calls it uses. A test that opens a stream brings its own answers
#pragma once
#include <stdint.h>
typedef struct AAudioStream AAudioStream; typedef struct AAudioStreamBuilder AAudioStreamBuilder;
typedef int32_t aaudio_result_t; typedef int32_t aaudio_stream_state_t; typedef int32_t aaudio_data_callback_result_t;
enum { AAUDIO_OK = 0, AAUDIO_ERROR_DISCONNECTED = -899, AAUDIO_ERROR_TIMEOUT = -898, AAUDIO_ERROR_NO_MEMORY = -897,
       AAUDIO_CALLBACK_RESULT_CONTINUE = 0, AAUDIO_DIRECTION_OUTPUT = 0, AAUDIO_PERFORMANCE_MODE_NONE = 10, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY = 12, AAUDIO_SHARING_MODE_SHARED = 1, AAUDIO_SHARING_MODE_EXCLUSIVE = 0,
       AAUDIO_FORMAT_PCM_I16 = 1, AAUDIO_USAGE_GAME = 14, AAUDIO_CONTENT_TYPE_MUSIC = 2,
       AAUDIO_STREAM_STATE_STOPPED = 10, AAUDIO_STREAM_STATE_CLOSED = 12, AAUDIO_STREAM_STATE_DISCONNECTED = 13 };
typedef aaudio_data_callback_result_t (*AAudioStream_dataCallback)(AAudioStream *, void *, void *, int32_t);
typedef void (*AAudioStream_errorCallback)(AAudioStream *, void *, aaudio_result_t);
aaudio_result_t AAudio_createStreamBuilder(AAudioStreamBuilder **);
const char *AAudio_convertResultToText(aaudio_result_t); const char *AAudio_convertStreamStateToText(aaudio_stream_state_t);
void AAudioStreamBuilder_setDirection(AAudioStreamBuilder *, int); void AAudioStreamBuilder_setPerformanceMode(AAudioStreamBuilder *, int);
void AAudioStreamBuilder_setSharingMode(AAudioStreamBuilder *, int); void AAudioStreamBuilder_setFormat(AAudioStreamBuilder *, int);
void AAudioStreamBuilder_setChannelCount(AAudioStreamBuilder *, int); void AAudioStreamBuilder_setSampleRate(AAudioStreamBuilder *, int);
void AAudioStreamBuilder_setUsage(AAudioStreamBuilder *, int); void AAudioStreamBuilder_setContentType(AAudioStreamBuilder *, int);
void AAudioStreamBuilder_setDataCallback(AAudioStreamBuilder *, AAudioStream_dataCallback, void *);
void AAudioStreamBuilder_setErrorCallback(AAudioStreamBuilder *, AAudioStream_errorCallback, void *);
aaudio_result_t AAudioStreamBuilder_openStream(AAudioStreamBuilder *, AAudioStream **); aaudio_result_t AAudioStreamBuilder_delete(AAudioStreamBuilder *);
aaudio_result_t AAudioStream_close(AAudioStream *); aaudio_result_t AAudioStream_requestStart(AAudioStream *); aaudio_result_t AAudioStream_requestStop(AAudioStream *);
int32_t AAudioStream_getBufferCapacityInFrames(AAudioStream *); int32_t AAudioStream_getDeviceId(AAudioStream *); int32_t AAudioStream_getFramesPerBurst(AAudioStream *);
int32_t AAudioStream_getPerformanceMode(AAudioStream *); int32_t AAudioStream_getSampleRate(AAudioStream *); int32_t AAudioStream_getSharingMode(AAudioStream *);
aaudio_stream_state_t AAudioStream_getState(AAudioStream *); aaudio_result_t AAudioStream_setBufferSizeInFrames(AAudioStream *, int32_t);
aaudio_result_t AAudioStream_waitForStateChange(AAudioStream *, aaudio_stream_state_t, aaudio_stream_state_t *, int64_t);
