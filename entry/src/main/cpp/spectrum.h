#ifndef QY_SPECTRUM_H
#define QY_SPECTRUM_H

#include <cstddef>
#include <array>
#include <cstdint>

constexpr size_t QY_SPECTRUM_WINDOW = 512;
std::array<double, 4> AnalyzeSpectrum(const float *samples, uint32_t rate);

#endif
