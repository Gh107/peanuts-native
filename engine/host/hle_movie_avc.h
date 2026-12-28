#pragma once
#include <stdint.h>
#include <stddef.h>
typedef struct mavc mavc;
mavc *mavc_new(void);
#ifdef PN_ANDROID_AVC
#include "../include/pn_rt_env.h"
#include "android/av_android.h"
mavc *mavc_create(int, const char *, __typeof__(&avc_sps_size), __typeof__(&avc_sps_in_order), __typeof__(&avc_sps_with_bound), __typeof__(&avc_rm_start), __typeof__(&avc_rm_picture), __typeof__(&nx_nv12_to_rgba));
#define mavc_new() mavc_create(DM_GAME_AVC_LOW_LATENCY, pn_env_get("DM_AVC_REORDER_AUTO"), avc_sps_size, avc_sps_in_order, avc_sps_with_bound, avc_rm_start, avc_rm_picture, nx_nv12_to_rgba)
#endif
void mavc_free(mavc *a);
void mavc_param_sets(mavc *a, const uint8_t *p, size_t n);   // SPS / PPS (Configure's csd-0 / csd-1), with or without Annex B start codes
void mavc_avcc(mavc *a, const uint8_t *p, size_t n);         // SPS / PPS from an AVCDecoderConfigurationRecord (the MP4 avcC box)
int mavc_decode(mavc *a, const uint8_t *p, int n, int64_t pts_us);   // one access unit; 0 = decoded (or nothing to decode), -1 = error
int mavc_take(mavc *a, int flush, uint8_t *nv12, int w, int h, int64_t *pts_us);   // the next picture in presentation order as NV12 (Y stride w, then interleaved UV at w*h; padded with black or cropped to w x h): 1 = written, its time in *pts_us, 0 = none yet; flush lets every queued picture out (end of stream)
int mavc_queued(const mavc *a);
void mavc_set_rgba(mavc *a);   // pictures come out as 4-byte RGBA (stride w * 4) instead of NV12: the native texture mode
void mavc_drop(mavc *a);   // a flush / seek: queued pictures are discarded
int mavc_colour(const mavc *a, int *bt709, int *full);   // what the SPS declares (movie_colour.rs), callable from any thread: 1 with *bt709 (0 BT.601, 1 BT.709, 2 BT.2020) and *full set, 0 while no SPS has been read
