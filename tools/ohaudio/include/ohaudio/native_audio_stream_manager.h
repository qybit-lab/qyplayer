#pragma once
#include "native_audiorenderer.h"
typedef struct OH_AudioStreamManager OH_AudioStreamManager;
typedef enum { AUDIOCOMMON_RESULT_SUCCESS = 0, AUDIOCOMMON_RESULT_ERROR_SYSTEM = 6800301 }
    OH_AudioCommon_Result;
enum { CH_LAYOUT_MONO = 4, CH_LAYOUT_STEREO = 3 };
typedef struct {
    int32_t samplingRate;
    uint64_t channelLayout;
    OH_AudioStream_EncodingType encodingType;
    OH_AudioStream_SampleFormat sampleFormat;
} OH_AudioStreamInfo;
