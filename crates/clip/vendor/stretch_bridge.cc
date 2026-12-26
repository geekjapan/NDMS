// SPDX-License-Identifier: AGPL-3.0-only

#include "signalsmith-stretch/signalsmith-stretch.h"
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <memory>

using Stretch = signalsmith::stretch::SignalsmithStretch<float>;
using StereoFrame = float[2];

namespace {

struct Input {
    const StereoFrame* frames;
    int64_t length;
    int64_t start;
    bool reverse;

    struct Channel {
        const Input& input;
        int channel;

        float operator[](int offset) const {
            auto frame = input.start + offset;
            if (input.reverse) {
                frame = input.length - 1 - frame;
            }
            if (frame < 0 || frame >= input.length) {
                return 0.0f;
            }
            return input.frames[frame][channel];
        }
    };

    Channel operator[](int channel) const { return {*this, channel}; }
};

struct Output {
    StereoFrame* frames;

    struct Channel {
        StereoFrame* frames;
        int channel;

        float& operator[](int offset) const { return frames[offset][channel]; }
    };

    Channel operator[](int channel) const { return {frames, channel}; }
};

}  // namespace

extern "C" Stretch* ndms_stretch_create(int32_t channels, int32_t window, int32_t hop,
                                       float pitch, float formant) noexcept {
    try {
        auto stretch = std::make_unique<Stretch>(0L);
        stretch->configure(channels, window, hop);
        stretch->setTransposeFactor(pitch);
        if (formant > 0) {
            stretch->setFormantFactor(formant, true);
        }
        return stretch.release();
    } catch (...) {
        return nullptr;
    }
}

extern "C" void ndms_stretch_destroy(Stretch* stretch) noexcept { delete stretch; }
extern "C" int32_t ndms_stretch_input_latency(const Stretch* stretch) noexcept {
    return stretch->inputLatency();
}
extern "C" int32_t ndms_stretch_output_latency(const Stretch* stretch) noexcept {
    return stretch->outputLatency();
}

extern "C" bool ndms_stretch_seek(Stretch* stretch, const StereoFrame* frames,
                                 int64_t length, int64_t start, bool reverse,
                                 int32_t input_size) noexcept {
    try {
        stretch->outputSeek(Input{frames, length, start, reverse}, input_size);
        return true;
    } catch (...) {
        return false;
    }
}

extern "C" bool ndms_stretch_process(Stretch* stretch, const StereoFrame* frames,
                                    int64_t length, int64_t start, bool reverse,
                                    int32_t input_size, StereoFrame* output,
                                    int32_t output_size) noexcept {
    try {
        stretch->process(Input{frames, length, start, reverse}, input_size,
                         Output{output}, output_size);
        return true;
    } catch (...) {
        return false;
    }
}

// SamplerStretch.cpp at Nota ea4778c2. Read from the selected region at device rate.
struct SamplerStretchInput {
    const StereoFrame* frames;
    double start, end, step;
    int64_t offset;
    bool reverse;

    struct Channel {
        const SamplerStretchInput& input;
        int channel;

        float operator[](int i) const noexcept {
            const double distance = static_cast<double>(input.offset + i) * input.step;
            if (distance < 0 || distance >= input.end - input.start) return 0;
            const double last = std::max(input.start, input.end - 1);
            const double position = std::clamp(
                input.reverse ? input.end - 1 - distance : input.start + distance, input.start, last);
            const auto frame = static_cast<int64_t>(position);
            const auto next = std::min(frame + 1, static_cast<int64_t>(last));
            const float a = input.frames[frame][channel];
            const float b = input.frames[next][channel];
            return a + (b - a) * static_cast<float>(position - frame);
        }
    };

    Channel operator[](int channel) const noexcept { return {*this, channel}; }
};

extern "C" Stretch* ndms_sampler_stretch_create(int32_t window, int32_t hop) noexcept {
    try {
        auto stretch = std::make_unique<Stretch>(0L);
        stretch->configure(2, window, hop, true);
        return stretch.release();
    } catch (...) {
        return nullptr;
    }
}

extern "C" bool ndms_sampler_stretch_process(
    Stretch* stretch, SamplerStretchInput input, double* consumed, int64_t* fed,
    float ratio, float pitch, float formant, bool prime, StereoFrame* output,
    int32_t frames) noexcept {
    try {
        stretch->setTransposeFactor(pitch);
        stretch->setFormantFactor(formant > 0 ? formant : 1.0f, formant > 0);
        const int32_t lookahead = stretch->outputSeekLength(ratio);
        input.offset = *fed;
        if (prime) {
            stretch->outputSeek(input, lookahead);
            input.offset += lookahead;
        }
        *consumed += static_cast<double>(ratio) * frames;
        const auto target = std::llround(*consumed) + lookahead;
        const auto limit = std::max<int64_t>(frames, static_cast<int64_t>(std::ceil(2.0 * ratio * frames)));
        const auto count = static_cast<int32_t>(std::clamp<int64_t>(target - input.offset, 0, limit));
        stretch->process(input, count, Output{output}, frames);
        *fed = input.offset + count;
        return true;
    } catch (...) {
        return false;
    }
}
