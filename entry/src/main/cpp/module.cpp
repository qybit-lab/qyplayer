#include <napi/native_api.h>
#include <sys/resource.h>
#include "spectrum.h"
#include <algorithm>
#include <array>
#include <chrono>
#include <condition_variable>
#include <cstddef>
#include <cstdint>
#include <fcntl.h>
#include <memory>
#include <mutex>
#include <new>
#include <unistd.h>

struct QySnapshot {
    uint32_t generation, track, loaded, running, playing, playIntent, focusLost, mode, estimatedDrains, skipped;
    uint32_t sourceRate, sourceBits, sourceChannels, sourceFloat, lossy;
    uint32_t outputRate, outputBits, outputFloat;
    uint32_t fileRate, fileBits, fileChannels, readRate, readChannels, readSample, streamId, streamEffect;
    uint32_t direct, noticeSeq, noticeTrack, noticeKind, noticeValue, offload;
    double fileBytes, positionMs, durationMs, underruns, queued, mp3Shortfall, mp3Trailing, systemUnderruns,
        queueLowMs;
};

// Mirrors `Snapshot` and `WINDOW` in native/src/ffi.rs, which asserts the same numbers.
static_assert(sizeof(QySnapshot) == 200, "QySnapshot must match the Rust Snapshot layout");
static_assert(offsetof(QySnapshot, fileBytes) == 128, "QySnapshot must match the Rust Snapshot layout");
static_assert(QY_SPECTRUM_WINDOW == 512, "the visual window must match the Rust WINDOW");

extern "C" {
void qy_play(uint32_t generation, uint32_t count, uint32_t track);
void qy_restore(uint32_t generation, uint32_t count, uint32_t track, uint32_t millis, uint32_t rate);
void qy_command(uint32_t kind, uint32_t value);
void qy_snapshot(QySnapshot *out, char *error, char *diagnostic);
uint32_t qy_visual(float *pcm);
void qy_analyze(const float *samples, uint32_t rate, double *out);
}

namespace {
struct OpenRequest {
    OpenRequest(uint32_t generation, uint32_t track) : generation(generation), track(track) {}
    ~OpenRequest() { if (fd >= 0) { close(fd); } }
    const uint32_t generation;
    const uint32_t track;
    bool done = false;
    int32_t fd = -1;
    std::mutex mutex;
    std::condition_variable cv;
};

std::mutex resolverMutex;
napi_threadsafe_function resolver = nullptr;
std::mutex noticeMutex;
napi_threadsafe_function notices = nullptr;

// Signals do not carry a snapshot. The UI reads the newest complete state, so
// one pending signal suffices even when several transitions happen together.
void Notify(napi_env env, napi_value callback, void *, void *)
{
    if (env == nullptr || callback == nullptr) { return; }
    napi_value receiver, result;
    if (napi_get_global(env, &receiver) == napi_ok) {
        napi_call_function(env, receiver, callback, 0, nullptr, &result);
    }
}

void CallResolver(napi_env env, napi_value callback, void *, void *data)
{
    std::unique_ptr<std::shared_ptr<OpenRequest>> holder(static_cast<std::shared_ptr<OpenRequest> *>(data));
    auto &request = **holder;
    int32_t fd = -1;
    if (env != nullptr && callback != nullptr) {
        napi_value args[2], global, result;
        if (napi_create_uint32(env, request.generation, &args[0]) == napi_ok &&
            napi_create_uint32(env, request.track, &args[1]) == napi_ok &&
            napi_get_global(env, &global) == napi_ok &&
            napi_call_function(env, global, callback, 2, args, &result) == napi_ok) {
            napi_get_value_int32(env, result, &fd);
        }
        bool pending = false;
        if (napi_is_exception_pending(env, &pending) == napi_ok && pending) {
            napi_value exception;
            napi_get_and_clear_last_exception(env, &exception);
        }
    }
    {
        std::lock_guard lock(request.mutex);
        request.fd = fd;
        request.done = true;
    }
    request.cv.notify_one();
}

napi_value Undefined(napi_env env)
{
    napi_value out = nullptr;
    napi_get_undefined(env, &out);
    return out;
}

napi_value SetResolver(napi_env env, napi_callback_info info)
{
    size_t count = 2;
    napi_value args[2], name;
    if (napi_get_cb_info(env, info, &count, args, nullptr, nullptr) != napi_ok || count != 2 ||
        napi_create_string_utf8(env, "QyBit local file", NAPI_AUTO_LENGTH, &name) != napi_ok) {
        return Undefined(env);
    }
    napi_threadsafe_function next;
    const auto status = napi_create_threadsafe_function(env, args[0], nullptr, name, 8, 1, nullptr, nullptr,
        nullptr, CallResolver, &next);
    if (status != napi_ok) {
        napi_throw_error(env, nullptr, "无法初始化本地文件读取");
        return nullptr;
    }
    napi_unref_threadsafe_function(env, next);
    napi_threadsafe_function change = nullptr;
    if (napi_create_threadsafe_function(env, args[1], nullptr, name, 1, 1, nullptr, nullptr,
            nullptr, Notify, &change) == napi_ok) {
        napi_unref_threadsafe_function(env, change);
    }
    {
        std::lock_guard guard(noticeMutex);
        if (notices != nullptr) { napi_release_threadsafe_function(notices, napi_tsfn_abort); }
        notices = change;
    }
    std::lock_guard lock(resolverMutex);
    if (resolver != nullptr) { napi_release_threadsafe_function(resolver, napi_tsfn_abort); }
    resolver = next;
    return Undefined(env);
}

napi_value ClearResolver(napi_env env, napi_callback_info)
{
    {
        std::lock_guard guard(noticeMutex);
        if (notices != nullptr) { napi_release_threadsafe_function(notices, napi_tsfn_abort); }
        notices = nullptr;
    }
    std::lock_guard lock(resolverMutex);
    if (resolver != nullptr) {
        napi_release_threadsafe_function(resolver, napi_tsfn_abort);
        resolver = nullptr;
    }
    return Undefined(env);
}

napi_value LeaseFd(napi_env env, napi_callback_info info)
{
    size_t count = 1;
    napi_value arg, result;
    int32_t fd = -1;
    if (napi_get_cb_info(env, info, &count, &arg, nullptr, nullptr) == napi_ok && count == 1) {
        napi_get_value_int32(env, arg, &fd);
    }
    int32_t leased = fd >= 0 ? fcntl(fd, F_DUPFD_CLOEXEC, 0) : -1;
    if (napi_create_int32(env, leased, &result) != napi_ok) {
        if (leased >= 0) { close(leased); }
        return Undefined(env);
    }
    return result;
}

template<size_t N>
bool ReadArgs(napi_env env, napi_callback_info info, std::array<uint32_t, N> &out)
{
    size_t count = N;
    std::array<napi_value, N> argv;
    if (napi_get_cb_info(env, info, &count, argv.data(), nullptr, nullptr) != napi_ok || count != N) { return false; }
    for (size_t i = 0; i < N; i++) {
        if (napi_get_value_uint32(env, argv[i], &out[i]) != napi_ok) { return false; }
    }
    return true;
}

napi_value Play(napi_env env, napi_callback_info info)
{
    std::array<uint32_t, 3> args;
    if (ReadArgs(env, info, args)) { qy_play(args[0], args[1], args[2]); }
    return Undefined(env);
}

napi_value Restore(napi_env env, napi_callback_info info)
{
    std::array<uint32_t, 5> args;
    if (ReadArgs(env, info, args)) { qy_restore(args[0], args[1], args[2], args[3], args[4]); }
    return Undefined(env);
}

napi_value Command(napi_env env, napi_callback_info info)
{
    std::array<uint32_t, 2> args;
    if (ReadArgs(env, info, args)) { qy_command(args[0], args[1]); }
    return Undefined(env);
}

void SetNumber(napi_env env, napi_value object, const char *name, double number)
{
    napi_value value;
    if (napi_create_double(env, number, &value) == napi_ok) { napi_set_named_property(env, object, name, value); }
}

void SetText(napi_env env, napi_value object, const char *name, const char *text)
{
    napi_value value;
    if (napi_create_string_utf8(env, text, NAPI_AUTO_LENGTH, &value) == napi_ok) {
        napi_set_named_property(env, object, name, value);
    }
}

napi_value Snapshot(napi_env env, napi_callback_info)
{
    QySnapshot snap {};
    char error[768] {}, diagnostic[768] {};
    qy_snapshot(&snap, error, diagnostic);
    napi_value out;
    if (napi_create_object(env, &out) != napi_ok) { return Undefined(env); }
    SetNumber(env, out, "generation", snap.generation);
    SetNumber(env, out, "track", snap.track);
    SetNumber(env, out, "loaded", snap.loaded);
    SetNumber(env, out, "running", snap.running);
    SetNumber(env, out, "playing", snap.playing);
    SetNumber(env, out, "playIntent", snap.playIntent);
    SetNumber(env, out, "focusLost", snap.focusLost);
    SetNumber(env, out, "mode", snap.mode);
    SetNumber(env, out, "estimatedDrains", snap.estimatedDrains);
    SetNumber(env, out, "skipped", snap.skipped);
    SetNumber(env, out, "sourceRate", snap.sourceRate);
    SetNumber(env, out, "sourceBits", snap.sourceBits);
    SetNumber(env, out, "sourceChannels", snap.sourceChannels);
    SetNumber(env, out, "sourceFloat", snap.sourceFloat);
    SetNumber(env, out, "lossy", snap.lossy);
    SetNumber(env, out, "outputRate", snap.outputRate);
    SetNumber(env, out, "outputBits", snap.outputBits);
    SetNumber(env, out, "outputFloat", snap.outputFloat);
    SetNumber(env, out, "fileRate", snap.fileRate);
    SetNumber(env, out, "fileBits", snap.fileBits);
    SetNumber(env, out, "fileChannels", snap.fileChannels);
    SetNumber(env, out, "readRate", snap.readRate);
    SetNumber(env, out, "readChannels", snap.readChannels);
    SetNumber(env, out, "readSample", snap.readSample);
    SetNumber(env, out, "streamId", snap.streamId);
    SetNumber(env, out, "streamEffect", snap.streamEffect);
    SetNumber(env, out, "direct", snap.direct);
    SetNumber(env, out, "noticeSeq", snap.noticeSeq);
    SetNumber(env, out, "noticeTrack", snap.noticeTrack);
    SetNumber(env, out, "noticeKind", snap.noticeKind);
    SetNumber(env, out, "noticeValue", snap.noticeValue);
    SetNumber(env, out, "fileBytes", snap.fileBytes);
    SetNumber(env, out, "positionMs", snap.positionMs);
    SetNumber(env, out, "durationMs", snap.durationMs);
    SetNumber(env, out, "underruns", snap.underruns);
    SetNumber(env, out, "queued", snap.queued);
    SetNumber(env, out, "mp3Shortfall", snap.mp3Shortfall);
    SetNumber(env, out, "mp3Trailing", snap.mp3Trailing);
    SetNumber(env, out, "systemUnderruns", snap.systemUnderruns);
    SetNumber(env, out, "offload", snap.offload);
    SetNumber(env, out, "queueLowMs", snap.queueLowMs);
    SetText(env, out, "error", error);
    SetText(env, out, "diagnostic", diagnostic);
    return out;
}

napi_value Visual(napi_env env, napi_callback_info)
{
    std::array<float, QY_SPECTRUM_WINDOW> samples {};
    uint32_t rate = qy_visual(samples.data());
    if (rate == 0) { return Undefined(env); }
    void *data;
    napi_value buffer, array, out;
    if (napi_create_arraybuffer(env, sizeof(samples), &data, &buffer) != napi_ok ||
        napi_create_typedarray(env, napi_float32_array, samples.size(), buffer, 0, &array) != napi_ok ||
        napi_create_object(env, &out) != napi_ok) {
        return Undefined(env);
    }
    std::copy(samples.begin(), samples.end(), static_cast<float *>(data));
    napi_set_named_property(env, out, "pcm", array);
    SetNumber(env, out, "rate", rate);
    return out;
}

napi_value Analyze(napi_env env, napi_callback_info info)
{
    size_t count = 2;
    napi_value args[2], storage, out;
    napi_typedarray_type type;
    size_t length, offset;
    void *data;
    uint32_t rate;
    if (napi_get_cb_info(env, info, &count, args, nullptr, nullptr) != napi_ok || count != 2 ||
        napi_get_value_uint32(env, args[1], &rate) != napi_ok ||
        napi_get_typedarray_info(env, args[0], &type, &length, &data, &storage, &offset) != napi_ok ||
        data == nullptr || type != napi_float32_array || length != QY_SPECTRUM_WINDOW) {
        napi_throw_type_error(env, nullptr, "FFT requires a 512-sample Float32Array and sample rate");
        return nullptr;
    }
    std::array<double, 4> bands {};
    qy_analyze(static_cast<const float *>(data), rate, bands.data());
    if (napi_create_array_with_length(env, bands.size(), &out) != napi_ok) { return Undefined(env); }
    for (uint32_t i = 0; i < bands.size(); i++) {
        napi_value value;
        if (napi_create_double(env, bands[i], &value) == napi_ok) { napi_set_element(env, out, i, value); }
    }
    return out;
}

napi_value PeakRss(napi_env env, napi_callback_info)
{
    struct rusage usage {};
    napi_value value;
    const double peak = getrusage(RUSAGE_SELF, &usage) == 0 ? usage.ru_maxrss : -1;
    if (napi_create_double(env, peak, &value) != napi_ok) { return Undefined(env); }
    return value;
}

napi_value Init(napi_env env, napi_value exports)
{
    const napi_property_descriptor properties[] = {
        {"setResolver", nullptr, SetResolver, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"clearResolver", nullptr, ClearResolver, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"leaseFd", nullptr, LeaseFd, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"play", nullptr, Play, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"restore", nullptr, Restore, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"command", nullptr, Command, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"snapshot", nullptr, Snapshot, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"visual", nullptr, Visual, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"analyze", nullptr, Analyze, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"peakRss", nullptr, PeakRss, nullptr, nullptr, nullptr, napi_default, nullptr},
    };
    napi_define_properties(env, exports, sizeof(properties) / sizeof(properties[0]), properties);
    return exports;
}
}

extern "C" void qy_status_changed()
{
    std::lock_guard guard(noticeMutex);
    if (notices != nullptr) {
        napi_call_threadsafe_function(notices, nullptr, napi_tsfn_nonblocking);
    }
}

extern "C" int32_t qy_resolve_fd(uint32_t generation, uint32_t track)
{
    auto request = std::make_shared<OpenRequest>(generation, track);
    {
        std::lock_guard lock(resolverMutex);
        if (resolver == nullptr) { return -1; }
        auto *data = new (std::nothrow) std::shared_ptr<OpenRequest>(request);
        if (data == nullptr) { return -1; }
        if (napi_call_threadsafe_function(resolver, data, napi_tsfn_nonblocking) != napi_ok) {
            delete data;
            return -1;
        }
    }
    std::unique_lock lock(request->mutex);
    if (!request->cv.wait_for(lock, std::chrono::seconds(4), [&] { return request->done; })) { return -1; }
    const int32_t fd = request->fd;
    request->fd = -1;
    return fd;
}

static napi_module module = {
    .nm_version = 1,
    .nm_flags = 0,
    .nm_filename = nullptr,
    .nm_register_func = Init,
    .nm_modname = "qy",
    .nm_priv = nullptr,
    .reserved = {0},
};

extern "C" __attribute__((constructor)) void RegisterQy()
{
    napi_module_register(&module);
}
