#include "spectrum.h"

#include <FASTKit/fast_dsp_transform.h>
#include <algorithm>
#include <cmath>
#include <numbers>

namespace {
class FastConfig {
public:
    FastConfig()
    {
        if (HMS_FAST_FFT_CreateConfig(&config_, 9) != FAST_ERROR_CODE_SUCCESS) {
            config_ = nullptr;
        }
    }

    ~FastConfig()
    {
        if (config_ != nullptr) { HMS_FAST_FFT_DestroyConfig(config_); }
    }

    FastConfig(const FastConfig &) = delete;
    FastConfig &operator=(const FastConfig &) = delete;
    FAST_FFTConfig *Get() const { return config_; }

private:
    FAST_FFTConfig *config_ = nullptr;
};
}

std::array<double, 4> AnalyzeSpectrum(const float *samples, uint32_t rate)
{
    // This function only runs in an ArkTS TaskPool worker.
    thread_local FastConfig config;
    if (config.Get() == nullptr || rate == 0) { return {}; }

    constexpr auto n = QY_SPECTRUM_WINDOW;
    std::array<float, n> window {};
    std::array<float, n / 2 + 1> real {}, imaginary {};
    double squares = 0;
    for (size_t i = 0; i < n; i++) {
        const float point = std::isfinite(samples[i]) ? samples[i] : 0;
        squares += point * point;
        window[i] = point * (0.5 - 0.5 * std::cos(2 * std::numbers::pi * i / (n - 1)));
    }

    if (HMS_FAST_FFT_ForwardTransform(config.Get(), n, window.data(), real.data(), imaginary.data()) !=
        FAST_ERROR_CODE_SUCCESS) {
        return {};
    }

    std::array<double, 4> bands {};
    for (size_t i = 1; i < n / 2; i++) {
        const double frequency = static_cast<double>(i) * rate / n;
        const size_t band = frequency < 280 ? 0 : frequency < 2200 ? 1 : 2;
        bands[band] += real[i] * real[i] + imaginary[i] * imaginary[i];
    }
    for (size_t i = 0; i < 3; i++) {
        bands[i] = std::min(1.0, std::sqrt(bands[i]) * 7 / n);
    }
    bands[3] = std::min(1.0, std::sqrt(squares / n) * 2.5);
    return bands;
}
