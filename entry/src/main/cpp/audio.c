#include <stdint.h>
#include <time.h>
#include <ohaudio/native_audiorenderer.h>
#include <ohaudio/native_audiostreambuilder.h>
#include <ohaudio/native_audio_stream_manager.h>

extern int32_t qy_oh_write(const void *cookie, void *buffer, int32_t bytes);
extern void qy_oh_interrupt(const void *cookie, int32_t hint);
extern void qy_oh_error(const void *cookie, int32_t error);
extern void qy_oh_device_change(const void *cookie, int32_t reason);

static int32_t write_audio(OH_AudioRenderer *renderer, void *cookie, void *data, int32_t bytes)
{
    (void)renderer;
    return qy_oh_write(cookie, data, bytes);
}

static void interrupt_audio(OH_AudioRenderer *renderer, void *cookie, OH_AudioInterrupt_ForceType force,
    OH_AudioInterrupt_Hint hint)
{
    (void)renderer;
    (void)force;
    qy_oh_interrupt(cookie, hint);
}

static void error_audio(OH_AudioRenderer *renderer, void *cookie, OH_AudioStream_Result error)
{
    (void)renderer;
    qy_oh_error(cookie, error);
}

// REASON_OLD_DEVICE_UNAVAILABLE (headphones unplugged, Bluetooth gone): the
// system moves the stream to another device and leaves pausing to the app.
static void device_audio(OH_AudioRenderer *renderer, void *cookie, OH_AudioStream_DeviceChangeReason reason)
{
    (void)renderer;
    qy_oh_device_change(cookie, reason);
}

int32_t qy_oh_open(int32_t rate, int32_t channels, int32_t sample, void *cookie, OH_AudioRenderer **renderer,
    int32_t *accepted_rate, int32_t *accepted_channels, int32_t *accepted_sample, uint32_t *stream_id)
{
    const OH_AudioStream_SampleFormat formats[] = {
        AUDIOSTREAM_SAMPLE_U8, AUDIOSTREAM_SAMPLE_S16LE, AUDIOSTREAM_SAMPLE_S24LE,
        AUDIOSTREAM_SAMPLE_S32LE, AUDIOSTREAM_SAMPLE_F32LE,
    };
    if (sample < 1 || sample >= (int32_t)(sizeof(formats) / sizeof(formats[0])) || rate <= 0) {
        return AUDIOSTREAM_ERROR_INVALID_PARAM;
    }

    OH_AudioStreamBuilder *builder = NULL;
    OH_AudioStream_Result result = OH_AudioStreamBuilder_Create(&builder, AUDIOSTREAM_TYPE_RENDERER);
    if (result != AUDIOSTREAM_SUCCESS) { return result; }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetSamplingRate(builder, rate); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetChannelCount(builder, channels); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetSampleFormat(builder, formats[sample]); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetEncodingType(builder, AUDIOSTREAM_ENCODING_TYPE_RAW); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetLatencyMode(builder, AUDIOSTREAM_LATENCY_MODE_NORMAL); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetRendererInfo(builder, AUDIOSTREAM_USAGE_MUSIC); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetRendererWriteDataCallbackAdvanced(builder, write_audio, cookie); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetRendererInterruptCallback(builder, interrupt_audio, cookie); }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_SetRendererErrorCallback(builder, error_audio, cookie); }
    if (result == AUDIOSTREAM_SUCCESS) {
        result = OH_AudioStreamBuilder_SetRendererOutputDeviceChangeCallback(builder, device_audio, cookie);
    }
    if (result == AUDIOSTREAM_SUCCESS) { result = OH_AudioStreamBuilder_GenerateRenderer(builder, renderer); }
    OH_AudioStreamBuilder_Destroy(builder);
    if (result != AUDIOSTREAM_SUCCESS) { return result; }

    // An unavailable stream ID only affects route reporting.
    if (OH_AudioRenderer_GetStreamId(*renderer, stream_id) != AUDIOSTREAM_SUCCESS) {
        *stream_id = 0;
    }
    OH_AudioStream_SampleFormat applied;
    result = OH_AudioRenderer_GetSampleFormat(*renderer, &applied);
    if (result == AUDIOSTREAM_SUCCESS) {
        *accepted_sample = applied;
        result = OH_AudioRenderer_GetSamplingRate(*renderer, accepted_rate);
    }
    if (result == AUDIOSTREAM_SUCCESS) {
        result = OH_AudioRenderer_GetChannelCount(*renderer, accepted_channels);
    }
    return result;
}

// Read-only, including when the renderer is already playing or paused.
uint32_t qy_oh_effect_mode(OH_AudioRenderer *renderer)
{
    OH_AudioStream_AudioEffectMode mode;
    if (OH_AudioRenderer_GetEffectMode(renderer, &mode) != AUDIOSTREAM_SUCCESS) { return 0; }
    if (mode == EFFECT_NONE) { return 1; }
    return mode == EFFECT_DEFAULT ? 2 : 0;
}

// Request the preference once at creation. Report the actual mode even on refusal.
uint32_t qy_oh_disable_effects(OH_AudioRenderer *renderer)
{
    (void)OH_AudioRenderer_SetEffectMode(renderer, EFFECT_NONE);
    return qy_oh_effect_mode(renderer);
}

int32_t qy_oh_start(OH_AudioRenderer *renderer)
{
    return OH_AudioRenderer_Start(renderer);
}

int32_t qy_oh_pause(OH_AudioRenderer *renderer)
{
    OH_AudioStream_State state;
    OH_AudioStream_Result result = OH_AudioRenderer_GetCurrentState(renderer, &state);
    if (result != AUDIOSTREAM_SUCCESS || state != AUDIOSTREAM_STATE_RUNNING) { return result; }
    result = OH_AudioRenderer_Pause(renderer);
    // A forced system interruption can pause the stream after the state query.
    if (result != AUDIOSTREAM_SUCCESS &&
        OH_AudioRenderer_GetCurrentState(renderer, &state) == AUDIOSTREAM_SUCCESS &&
        state == AUDIOSTREAM_STATE_PAUSED) {
        return AUDIOSTREAM_SUCCESS;
    }
    return result;
}

int64_t qy_oh_position(OH_AudioRenderer *renderer)
{
    int64_t frames = 0;
    int64_t time = 0;
    return OH_AudioRenderer_GetAudioTimestampInfo(renderer, &frames, &time) == AUDIOSTREAM_SUCCESS ? frames : -1;
}

// Underflows counted by the audio service for this stream (its own buffers ran
// dry), as opposed to the app's write callback finding the queue empty.
// -1 if not available.
int64_t qy_oh_underflows(OH_AudioRenderer *renderer)
{
    uint32_t count = 0;
    return OH_AudioRenderer_GetUnderflowCount(renderer, &count) == AUDIOSTREAM_SUCCESS ? (int64_t)count : -1;
}

// Monotonic now in ns, the clock OHAudio timestamps use.
int64_t qy_oh_now_ns(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        return -1;
    }
    return (int64_t)now.tv_sec * 1000000000LL + now.tv_nsec;
}

// Frames presented by now: the last position committed to hardware,
// extrapolated with the monotonic clock the timestamp uses. -1 while the
// stream is not running, before its first commit, or for a stamp taken before
// `not_before_ns` (the last start: a stamp from before a pause would run the
// clock ahead). Low-power (offload) routes update the stamp rarely, so stamps
// up to 10 s old are extrapolated rather than dropped.
int64_t qy_oh_presented(OH_AudioRenderer *renderer, int32_t rate, int64_t not_before_ns)
{
    int64_t frames = 0;
    int64_t stamp = 0;
    int64_t now = qy_oh_now_ns();
    if (rate <= 0 || now < 0 || OH_AudioRenderer_GetAudioTimestampInfo(renderer, &frames, &stamp) != AUDIOSTREAM_SUCCESS ||
        frames < 0 || stamp < not_before_ns) {
        return -1;
    }
    int64_t elapsed = now - stamp;
    if (elapsed < 0) {
        elapsed = 0;
    }
    if (elapsed > 10000000000LL) {
        return -1;
    }
    return frames + elapsed * rate / 1000000000LL;
}

static int32_t stream_info(int32_t rate, int32_t channels, int32_t sample, OH_AudioStreamManager **manager,
    OH_AudioStreamInfo *info)
{
    const OH_AudioStream_SampleFormat formats[] = {
        AUDIOSTREAM_SAMPLE_U8, AUDIOSTREAM_SAMPLE_S16LE, AUDIOSTREAM_SAMPLE_S24LE,
        AUDIOSTREAM_SAMPLE_S32LE, AUDIOSTREAM_SAMPLE_F32LE,
    };
    *manager = NULL;
    if (sample < 1 || sample >= (int32_t)(sizeof(formats) / sizeof(formats[0])) || rate <= 0 ||
        (channels != 1 && channels != 2) ||
        OH_AudioManager_GetAudioStreamManager(manager) != AUDIOCOMMON_RESULT_SUCCESS || *manager == NULL) {
        return -1;
    }
    info->samplingRate = rate;
    info->channelLayout = channels == 1 ? CH_LAYOUT_MONO : CH_LAYOUT_STEREO;
    info->encodingType = AUDIOSTREAM_ENCODING_TYPE_RAW;
    info->sampleFormat = formats[sample];
    return 0;
}

// Whether the system can play this PCM format to the current output device
// without its mixer (direct playback, API 26.0.0). This states what the system
// supports for the format and device, not which path a stream took.
// 1 yes, 0 no, -1 unknown.
int32_t qy_oh_direct_supported(int32_t rate, int32_t channels, int32_t sample)
{
    OH_AudioStreamManager *manager;
    OH_AudioStreamInfo info;
    if (stream_info(rate, channels, sample, &manager, &info) != 0) {
        return -1;
    }
    return OH_AudioStreamManager_IsDirectPlaybackSupported(manager, &info, AUDIOSTREAM_USAGE_MUSIC) ? 1 : 0;
}

// Whether the system has a low-power (offload) path for this format and device
// (API 26.0.0). The system decides when to use it, typically with the screen
// off; an app cannot request it. 1 yes, 0 no, -1 unknown.
int32_t qy_oh_offload_supported(int32_t rate, int32_t channels, int32_t sample)
{
    OH_AudioStreamManager *manager;
    OH_AudioStreamInfo info;
    if (stream_info(rate, channels, sample, &manager, &info) != 0) {
        return -1;
    }
    return OH_AudioStreamManager_IsOffloadPlaybackSupported(manager, &info, AUDIOSTREAM_USAGE_MUSIC) ? 1 : 0;
}

// The route's latency estimate in milliseconds, -1 if unavailable.
int32_t qy_oh_latency_ms(OH_AudioRenderer *renderer)
{
    int32_t latency = 0;
    if (OH_AudioRenderer_GetLatency(renderer, AUDIOSTREAM_LATENCY_TYPE_ALL, &latency) != AUDIOSTREAM_SUCCESS ||
        latency < 0) {
        return -1;
    }
    return latency;
}

// Only called once per drain on the stream worker. Account for callback buffering
// in addition to the route's estimate, which excludes live buffer occupancy.
int32_t qy_oh_tail_wait_ms(OH_AudioRenderer *renderer, int32_t rate)
{
    int32_t latency = 0;
    if (OH_AudioRenderer_GetLatency(renderer, AUDIOSTREAM_LATENCY_TYPE_ALL, &latency) != AUDIOSTREAM_SUCCESS ||
        latency < 0 || latency > 3000) {
        latency = 500;
    }
    int32_t frames = 0;
    if (rate <= 0 || OH_AudioRenderer_GetFrameSizeInCallback(renderer, &frames) != AUDIOSTREAM_SUCCESS ||
        frames <= 0 || frames > rate) {
        return latency + 350;
    }
    return latency + 200 + (int32_t)((3000LL * frames + rate - 1) / rate);
}

int32_t qy_oh_close(OH_AudioRenderer *renderer)
{
    OH_AudioStream_State state;
    if (OH_AudioRenderer_GetCurrentState(renderer, &state) == AUDIOSTREAM_SUCCESS &&
        (state == AUDIOSTREAM_STATE_RUNNING || state == AUDIOSTREAM_STATE_PAUSED)) {
        OH_AudioRenderer_Stop(renderer);
    }
    return OH_AudioRenderer_Release(renderer);
}
