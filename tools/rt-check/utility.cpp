// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/Device.h"
#include "nota/dsp/DeviceRegistry.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <chrono>
#include <cstdint>
#include <cstdio>

int main() {
    using Clock = std::chrono::steady_clock;
    constexpr int blocks = 2048;
    constexpr int frames = 128;
    nota::devices::registerBuiltinDevices();
    auto effect = nota::dsp::DeviceRegistry::createAudioEffect(4);
    assert(effect && effect->builtinKind() == 4);
    effect->setSampleRate(48000, frames);
    effect->setParam(7, 1.0f);
    assert(effect->latencySamples() == 0);

    std::array<int64_t, blocks> timings{};
    for (int draw = 0; draw <= blocks; ++draw) {
        std::array<float, 2 * frames> input{};
        for (int frame = 0; frame < frames; ++frame) {
            const float signal = static_cast<float>(1 + (frame + draw) % 31) / 256.0f;
            input[2 * frame] = signal;
            input[2 * frame + 1] = -signal * 0.5f;
        }
        auto pcm = input;
        const auto before = Clock::now();
        effect->process(pcm.data(), frames);
        const auto elapsed = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - before);
        for (int frame = 0; frame < frames; ++frame) {
            assert(pcm[2 * frame] == -input[2 * frame] && pcm[2 * frame + 1] == input[2 * frame + 1]);
        }
        if (draw > 0) timings[draw - 1] = elapsed.count();
    }
    std::sort(timings.begin(), timings.end());
    std::printf("{\"blocks\":%d,\"samples_per_block\":256,\"latency_frames\":0,"
                "\"process_p99_ns\":%lld,\"process_max_ns\":%lld}\n",
                blocks, static_cast<long long>(timings[(blocks * 99 + 99) / 100 - 1]),
                static_cast<long long>(timings.back()));
}
