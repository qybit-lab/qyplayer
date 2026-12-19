// Minimal host-only types for the OHAudio calls used by audio.c. The real
// 26.0.1 headers independently type-check the service when DevEco is present.
#pragma once
#include <stdbool.h>
#include <stdint.h>

typedef struct OH_AudioRendererStruct OH_AudioRenderer;
typedef enum { AUDIOSTREAM_SUCCESS = 0, AUDIOSTREAM_ERROR_INVALID_PARAM = 1,
    AUDIOSTREAM_ERROR_SYSTEM = 3, AUDIOSTREAM_ERROR_UNSUPPORTED_FORMAT = 4 } OH_AudioStream_Result;
typedef enum { AUDIOSTREAM_STATE_PREPARED = 1, AUDIOSTREAM_STATE_RUNNING = 2,
    AUDIOSTREAM_STATE_STOPPED = 3, AUDIOSTREAM_STATE_PAUSED = 5 } OH_AudioStream_State;
typedef enum { AUDIOSTREAM_SAMPLE_U8 = 0, AUDIOSTREAM_SAMPLE_S16LE = 1,
    AUDIOSTREAM_SAMPLE_S24LE = 2, AUDIOSTREAM_SAMPLE_S32LE = 3,
    AUDIOSTREAM_SAMPLE_F32LE = 4 } OH_AudioStream_SampleFormat;
typedef enum { AUDIOSTREAM_ENCODING_TYPE_RAW = 0 } OH_AudioStream_EncodingType;
typedef enum { AUDIOSTREAM_USAGE_MUSIC = 1 } OH_AudioStream_Usage;
typedef enum { AUDIOSTREAM_LATENCY_TYPE_ALL = 0 } OH_AudioStream_LatencyType;
typedef enum { EFFECT_NONE = 0, EFFECT_DEFAULT = 1 } OH_AudioStream_AudioEffectMode;
typedef enum { AUDIOSTREAM_INTERRUPT_FORCE = 0 } OH_AudioInterrupt_ForceType;
typedef enum { AUDIOSTREAM_INTERRUPT_HINT_PAUSE = 2 } OH_AudioInterrupt_Hint;
typedef enum { REASON_NEW_DEVICE_AVAILABLE = 1, REASON_OLD_DEVICE_UNAVAILABLE = 2 }
    OH_AudioStream_DeviceChangeReason;
typedef int32_t (*OH_AudioRenderer_OnWriteDataCallbackAdvanced)(OH_AudioRenderer *, void *, void *, int32_t);
typedef void (*OH_AudioRenderer_OnInterruptCallback)(OH_AudioRenderer *, void *,
    OH_AudioInterrupt_ForceType, OH_AudioInterrupt_Hint);
typedef void (*OH_AudioRenderer_OnErrorCallback)(OH_AudioRenderer *, void *, OH_AudioStream_Result);
typedef void (*OH_AudioRenderer_OutputDeviceChangeCallback)(OH_AudioRenderer *, void *,
    OH_AudioStream_DeviceChangeReason);
