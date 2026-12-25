// SPDX-License-Identifier: AGPL-3.0-only

#include "signalsmith-stretch/signalsmith-stretch.h"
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
