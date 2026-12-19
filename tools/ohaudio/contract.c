// One isolated scenario per process. Only the system and ArkTS file resolver
// are simulated. Production audio.c and the host Rust staticlib supply the rest.
#include <assert.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <ohaudio/native_audiorenderer.h>
#include <ohaudio/native_audiostreambuilder.h>
#include <ohaudio/native_audio_stream_manager.h>
#include "snapshot.h"

#ifdef NDEBUG
#error The contract checks require assertions
#endif

extern void qy_play(uint32_t generation, uint32_t count, uint32_t track);
extern void qy_command(uint32_t kind, uint32_t value);
extern void qy_snapshot(struct QySnapshot *out, char *error, char *diagnostic);

static const char *scenario, *accepted, *direct;
static int rate, attempts, builders, destroys, opens, releases, effect_requests, effect_reads;
static atomic_int generation = 1;
static char order[8];
static atomic_bool rerouted;
static atomic_int route_changes;
static pthread_t driver;
static atomic_int state;
static atomic_long frames;
static pthread_mutex_t callback_lock = PTHREAD_MUTEX_INITIALIZER;
static int builder_token, renderer_token, manager_token;
#define BUILDER ((OH_AudioStreamBuilder *)&builder_token)
#define RENDERER ((OH_AudioRenderer *)&renderer_token)
#define MANAGER ((OH_AudioStreamManager *)&manager_token)
#define CASE(name) (strcmp(scenario, name) == 0)
#define OK AUDIOSTREAM_SUCCESS
#define FAIL AUDIOSTREAM_ERROR_SYSTEM
typedef OH_AudioStream_Result Result;

static struct {
    int32_t rate, channels;
    OH_AudioStream_SampleFormat sample;
    bool raw, normal, music;
    void *cookie;
    OH_AudioRenderer_OnWriteDataCallbackAdvanced write;
    OH_AudioRenderer_OnInterruptCallback interrupt;
    OH_AudioRenderer_OnErrorCallback error;
    OH_AudioRenderer_OutputDeviceChangeCallback device;
} stream;

int32_t qy_resolve_fd(uint32_t requested, uint32_t track)
{
    assert(requested == (unsigned)generation && track == 0);
    return open("input", O_RDONLY);
}
void qy_status_changed(void) {}

Result OH_AudioStreamBuilder_Create(OH_AudioStreamBuilder **out, OH_AudioStream_Type type)
{
    assert(type == AUDIOSTREAM_TYPE_RENDERER && destroys == builders && releases == opens);
    if (CASE("create-failed")) return FAIL;
    ++builders;
    memset(&stream, 0, sizeof(stream));
    *out = BUILDER;
    return OK;
}

Result OH_AudioStreamBuilder_Destroy(OH_AudioStreamBuilder *b)
{
    assert(b == BUILDER && destroys < builders);
    ++destroys;
    return OK;
}

Result OH_AudioStreamBuilder_SetSamplingRate(OH_AudioStreamBuilder *b, int32_t value)
{
    assert(b == BUILDER && value == rate);
    stream.rate = value;
    return OK;
}

Result OH_AudioStreamBuilder_SetChannelCount(OH_AudioStreamBuilder *b, int32_t value)
{
    assert(b == BUILDER && value == 2);
    stream.channels = value;
    return OK;
}

Result OH_AudioStreamBuilder_SetSampleFormat(OH_AudioStreamBuilder *b, OH_AudioStream_SampleFormat value)
{
    assert(b == BUILDER && value >= 1 && value <= 4 && attempts < 4);
    order[attempts++] = '0' + value;
    stream.sample = value;
    return CASE("setter-failed") ? FAIL : OK;
}

Result OH_AudioStreamBuilder_SetLatencyMode(OH_AudioStreamBuilder *b, OH_AudioStream_LatencyMode value)
{
    assert(b == BUILDER && value == AUDIOSTREAM_LATENCY_MODE_NORMAL);
    stream.normal = true;
    return OK;
}

Result OH_AudioStreamBuilder_SetEncodingType(OH_AudioStreamBuilder *b, OH_AudioStream_EncodingType value)
{
    assert(b == BUILDER && value == AUDIOSTREAM_ENCODING_TYPE_RAW);
    stream.raw = true;
    return OK;
}

Result OH_AudioStreamBuilder_SetRendererInfo(OH_AudioStreamBuilder *b, OH_AudioStream_Usage value)
{
    assert(b == BUILDER && value == AUDIOSTREAM_USAGE_MUSIC);
    stream.music = true;
    return OK;
}

#define REGISTER(suffix, type, member) \
    Result OH_AudioStreamBuilder_SetRenderer##suffix(OH_AudioStreamBuilder *b, type cb, void *cookie) \
    { \
        assert(b == BUILDER && cb && cookie && (!stream.cookie || stream.cookie == cookie)); \
        stream.member = cb; \
        stream.cookie = cookie; \
        return OK; \
    }
REGISTER(WriteDataCallbackAdvanced, OH_AudioRenderer_OnWriteDataCallbackAdvanced, write)
REGISTER(InterruptCallback, OH_AudioRenderer_OnInterruptCallback, interrupt)
REGISTER(ErrorCallback, OH_AudioRenderer_OnErrorCallback, error)
REGISTER(OutputDeviceChangeCallback, OH_AudioRenderer_OutputDeviceChangeCallback, device)

Result OH_AudioStreamBuilder_GenerateRenderer(OH_AudioStreamBuilder *b, OH_AudioRenderer **out)
{
    assert(b == BUILDER && stream.music && stream.normal && stream.raw);
    assert(stream.rate == rate && stream.channels == 2 && stream.sample != 0);
    assert(stream.write && stream.interrupt && stream.error && stream.device);
    assert(!CASE("setter-failed"));
    if (!strchr(accepted, '0' + stream.sample)) return AUDIOSTREAM_ERROR_UNSUPPORTED_FORMAT;
    ++opens;
    *out = RENDERER;
    state = AUDIOSTREAM_STATE_PREPARED;
    return OK;
}

Result OH_AudioRenderer_GetStreamId(OH_AudioRenderer *r, uint32_t *out)
{
    assert(r == RENDERER);
    *out = 738 + generation;
    return CASE("id-unavailable") ? FAIL : OK;
}

Result OH_AudioRenderer_GetSampleFormat(OH_AudioRenderer *r, OH_AudioStream_SampleFormat *out)
{
    assert(r == RENDERER);
    *out = CASE("format-mismatch") ? AUDIOSTREAM_SAMPLE_S16LE : stream.sample;
    return CASE("format-failed") ? FAIL : OK;
}

Result OH_AudioRenderer_GetSamplingRate(OH_AudioRenderer *r, int32_t *out)
{
    assert(r == RENDERER);
    *out = CASE("rate-mismatch") || (CASE("rate-retry") && opens == 1) ? 48000 : stream.rate;
    return CASE("rate-failed") ? FAIL : OK;
}

Result OH_AudioRenderer_GetChannelCount(OH_AudioRenderer *r, int32_t *out)
{
    assert(r == RENDERER);
    *out = CASE("channels-mismatch") ? 1 : stream.channels;
    return CASE("channels-failed") ? FAIL : OK;
}

Result OH_AudioRenderer_SetEffectMode(OH_AudioRenderer *r, OH_AudioStream_AudioEffectMode mode)
{
    assert(r == RENDERER && mode == EFFECT_NONE && state == AUDIOSTREAM_STATE_PREPARED);
    ++effect_requests;
    return CASE("set-denied") || CASE("already-none") ? FAIL : OK;
}

static OH_AudioStream_AudioEffectMode service_effect(void)
{
    return (CASE("set-denied") || CASE("kept-default") || rerouted) ? EFFECT_DEFAULT : EFFECT_NONE;
}

Result OH_AudioRenderer_GetEffectMode(OH_AudioRenderer *r, OH_AudioStream_AudioEffectMode *out)
{
    assert(r == RENDERER && effect_requests > 0);
    // The driver delivers the route callback. Query only on a worker.
    assert(!pthread_equal(pthread_self(), driver));
    ++effect_reads;
    *out = service_effect();
    if (CASE("unknown-mode") || (rerouted && CASE("reroute-unknown"))) {
        *out = (OH_AudioStream_AudioEffectMode)99;
    }
    return CASE("get-failed") || (rerouted && CASE("reroute-failed")) ? FAIL : OK;
}

OH_AudioCommon_Result OH_AudioManager_GetAudioStreamManager(OH_AudioStreamManager **out)
{
    *out = MANAGER;
    return CASE("manager-unavailable") ? AUDIOCOMMON_RESULT_ERROR_SYSTEM : AUDIOCOMMON_RESULT_SUCCESS;
}

static void validate_info(OH_AudioStreamManager *m, OH_AudioStreamInfo *info, OH_AudioStream_Usage usage)
{
    assert(m == MANAGER && info->samplingRate == rate && info->channelLayout == CH_LAYOUT_STEREO);
    assert(info->encodingType == AUDIOSTREAM_ENCODING_TYPE_RAW && usage == AUDIOSTREAM_USAGE_MUSIC);
}

bool OH_AudioStreamManager_IsDirectPlaybackSupported(OH_AudioStreamManager *m,
    OH_AudioStreamInfo *info, OH_AudioStream_Usage usage)
{
    validate_info(m, info, usage);
    return !rerouted && strchr(direct, '0' + info->sampleFormat) != NULL;
}

bool OH_AudioStreamManager_IsOffloadPlaybackSupported(OH_AudioStreamManager *m,
    OH_AudioStreamInfo *info, OH_AudioStream_Usage usage)
{
    validate_info(m, info, usage);
    assert(info->sampleFormat == stream.sample);
    return rerouted;
}

Result OH_AudioRenderer_GetCurrentState(OH_AudioRenderer *r, OH_AudioStream_State *out)
{
    assert(r == RENDERER);
    *out = state;
    return OK;
}

Result OH_AudioRenderer_Start(OH_AudioRenderer *r)
{
    assert(r == RENDERER && effect_requests == generation && effect_reads == generation + route_changes);
    assert(state == AUDIOSTREAM_STATE_PREPARED || state == AUDIOSTREAM_STATE_PAUSED);
    state = AUDIOSTREAM_STATE_RUNNING;
    return OK;
}

Result OH_AudioRenderer_Pause(OH_AudioRenderer *r)
{
    assert(r == RENDERER && state == AUDIOSTREAM_STATE_RUNNING);
    state = AUDIOSTREAM_STATE_PAUSED;
    return OK;
}

Result OH_AudioRenderer_Stop(OH_AudioRenderer *r)
{
    assert(r == RENDERER);
    state = AUDIOSTREAM_STATE_STOPPED;
    return OK;
}

Result OH_AudioRenderer_Release(OH_AudioRenderer *r)
{
    pthread_mutex_lock(&callback_lock);
    assert(r == RENDERER && releases < opens && state != AUDIOSTREAM_STATE_RUNNING);
    ++releases;
    pthread_mutex_unlock(&callback_lock);
    return OK;
}

Result OH_AudioRenderer_GetAudioTimestampInfo(OH_AudioRenderer *r, int64_t *position, int64_t *stamp)
{
    struct timespec ts;
    assert(r == RENDERER && clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    *position = frames;
    *stamp = ts.tv_sec * 1000000000LL + ts.tv_nsec;
    return OK;
}

Result OH_AudioRenderer_GetFrameSizeInCallback(OH_AudioRenderer *r, int32_t *out)
{
    assert(r == RENDERER);
    *out = 256;
    return OK;
}

Result OH_AudioRenderer_GetUnderflowCount(OH_AudioRenderer *r, uint32_t *out)
{
    assert(r == RENDERER);
    *out = 0;
    return OK;
}

Result OH_AudioRenderer_GetLatency(OH_AudioRenderer *r, OH_AudioStream_LatencyType type, int32_t *out)
{
    assert(r == RENDERER && type == AUDIOSTREAM_LATENCY_TYPE_ALL);
    *out = 15;
    return OK;
}

// Include the unmodified production bridge after the mocks so the same C
// definitions serve as host prototypes. The SDK build checks them separately.
#include "audio.c"

_Static_assert(AUDIOSTREAM_SAMPLE_S16LE == 1 && AUDIOSTREAM_SAMPLE_S24LE == 2 &&
    AUDIOSTREAM_SAMPLE_S32LE == 3 && AUDIOSTREAM_SAMPLE_F32LE == 4, "Rust sample ABI");
_Static_assert(sizeof(struct QySnapshot) == 200, "snapshot ABI");
static struct QySnapshot snapshot(void)
{
    struct QySnapshot s;
    char error[768], diagnostic[768];
    qy_snapshot(&s, error, diagnostic);
    return s;
}

static void tick(void)
{
    nanosleep(&(struct timespec){.tv_nsec = 1000000}, NULL);
}

// Simulate callbacks only while the renderer owns its cookie. The release
// barrier prevents any final write from racing destruction on the Rust worker.
static void pull(int requested, int expected, int stride)
{
    unsigned char buf[4128];
    memset(buf, 0xa5, sizeof(buf));
    pthread_mutex_lock(&callback_lock);
    assert(state == AUDIOSTREAM_STATE_RUNNING && requested <= 4096);
    int got = stream.write(RENDERER, stream.cookie, buf + 16, requested);
    assert(got == expected && got % stride == 0);
    for (int i = 0; i < 16; ++i) assert(buf[i] == 0xa5);
    for (size_t i = 16 + got; i < sizeof(buf); ++i) assert(buf[i] == 0xa5);
    frames += got / stride;
    pthread_mutex_unlock(&callback_lock);
    assert(fwrite(buf + 16, 1, got, stdout) == (size_t)got);
}

static void exercise_route(bool away, unsigned expected_effect, bool paused)
{
    rerouted = away;
    ++route_changes;
    stream.device(RENDERER, stream.cookie, REASON_NEW_DEVICE_AVAILABLE);
    struct QySnapshot s;
    do {
        tick();
        s = snapshot();
    } while (s.direct != (away ? 1u : 2u) || s.offload != (away ? 2u : 1u));
    // Capabilities and effect must change in the same published readback.
    assert(s.streamEffect == expected_effect);
    assert(s.streamId == 739 && s.readRate == (unsigned)rate && s.readSample == 2 && s.readChannels == 2);
    assert(state == (paused ? AUDIOSTREAM_STATE_PAUSED : AUDIOSTREAM_STATE_RUNNING));
    assert(s.playing == !paused && frames == 17);
    assert(effect_requests == 1 && effect_reads == 1 + route_changes);
}

static struct QySnapshot start_playback(void)
{
    qy_play(generation, 1, 0);
    struct QySnapshot s;
    do {
        tick();
        s = snapshot();
    } while (s.running && (!s.playing || state != AUDIOSTREAM_STATE_RUNNING));
    return s;
}

static void drain(int total, int stride)
{
    while (frames < total) {
        int remaining = total - frames;
        pull(509 * stride, (remaining < 509 ? remaining : 509) * stride, stride);
    }
}

static void check_end(int total)
{
    struct QySnapshot s;
    do {
        tick();
        s = snapshot();
    } while (s.running);
    assert(effect_requests == generation && effect_reads == generation + route_changes);
    if (CASE("error")) {
        assert(s.noticeSeq && s.noticeKind == 8);
    } else {
        assert(!s.skipped && !s.noticeSeq && !s.underruns && frames == total);
    }
}

int main(int argc, char **argv)
{
    assert(argc == 9);
    driver = pthread_self();
    scenario = argv[1];
    rate = atoi(argv[2]);
    direct = argv[3];
    accepted = argv[4];
    const char *expected_order = argv[5];
    int sample = atoi(argv[6]);
    unsigned effect = atoi(argv[7]);
    int total = atoi(argv[8]);
    assert(rate > 0 && total > 512);
    assert(qy_oh_open(rate, 2, 0, NULL, NULL, NULL, NULL, NULL, NULL) == AUDIOSTREAM_ERROR_INVALID_PARAM);
    assert(qy_oh_open(0, 2, 1, NULL, NULL, NULL, NULL, NULL, NULL) == AUDIOSTREAM_ERROR_INVALID_PARAM);
    assert(qy_oh_direct_supported(rate, 3, 2) == -1 && qy_oh_offload_supported(rate, 2, 5) == -1);
    struct QySnapshot s = start_playback();
    if (!sample) {
        assert(!s.running && s.noticeSeq && effect_requests == 0 && effect_reads == 0);
    } else {
        assert(s.playing && s.readSample == (unsigned)sample && s.readChannels == 2);
        assert(s.sourceRate == (unsigned)rate && s.outputRate == s.sourceRate && s.readRate == s.sourceRate);
        assert(s.streamId == (CASE("id-unavailable") ? 0u : 739u));
        assert(s.streamEffect == effect);
        assert(s.direct == (CASE("manager-unavailable") ? 0u : strchr(direct, '0' + sample) ? 2u : 1u));
        assert(s.offload == (CASE("manager-unavailable") ? 0u : 1u));
        int stride = (int[]){0, 4, 6, 8, 8}[sample];
        pull(0, 0, stride);
        pull(stride - 1, 0, stride);
        pull(17 * stride + 1, 17 * stride, stride);
        if (CASE("reroute")) exercise_route(true, 2, false);
        if (CASE("reroute-failed") || CASE("reroute-unknown")) {
            exercise_route(true, 0, false);
            exercise_route(false, 1, false);
        }
        if (CASE("pause") || CASE("reroute-paused")) {
            stream.interrupt(RENDERER, stream.cookie, AUDIOSTREAM_INTERRUPT_FORCE, AUDIOSTREAM_INTERRUPT_HINT_PAUSE);
            while (state != AUDIOSTREAM_STATE_PAUSED) tick();
            assert(snapshot().focusLost);
            if (CASE("reroute-paused")) exercise_route(true, 2, true);
            qy_command(1, 0);
            while (state != AUDIOSTREAM_STATE_RUNNING) tick();
        }
        if (CASE("error")) {
            stream.error(RENDERER, stream.cookie, AUDIOSTREAM_ERROR_SYSTEM);
        } else {
            drain(total, stride);
        }
        check_end(total);
        if (CASE("reroute")) {
            // A replacement renderer must not inherit the first readback.
            generation = 2;
            frames = 0;
            s = start_playback();
            assert(s.playing && s.streamId == 740 && s.streamEffect == 2);
            assert(s.direct == 1 && s.offload == 2 && s.readSample == (unsigned)sample);
            drain(total, stride);
            check_end(total);
        }
    }
    assert(strcmp(order, expected_order) == 0);
    assert(builders == destroys && opens == releases);
    fprintf(stderr, "PASS %s %s %d %d %ld\n", scenario, order, effect_requests, effect_reads, (long)frames * generation);
    return 0;
}
