// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/MidiDevice.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>

int main() {
    using nota::dsp::MidiEv;
    using Clock = std::chrono::steady_clock;
    constexpr int voices = 16;
    constexpr int blocks = 2048;
    constexpr int frames = 128;
    constexpr std::array parameters{1.0f, 90.0f / 126.0f, 0.0f, 0.0f, 2.0f, 1.0f, 0.0f, 0.0f, 0.0f};
    nota::devices::registerBuiltinDevices();
    auto velocity = nota::dsp::DeviceRegistry::createMidiEffect(4);
    assert(velocity && velocity->midiKind() == 4);
    velocity->setSampleRate(48000, frames);
    for (int i = 0; i < static_cast<int>(parameters.size()); ++i) {
        velocity->setParam(i, parameters[i]);
    }

    std::array<MidiEv, voices> input;
    std::array<MidiEv, voices> output;
    std::array<int64_t, blocks> timings{};
    for (int block = -1; block < blocks; ++block) {
        for (int voice = 0; voice < voices; ++voice) {
            const int step = 1 + (block + 1 + voice) % 127;
            input[voice] = {voice + 1, true, 48 + voice, static_cast<float>(step) / 127.0f,
                            0.0f, {0, static_cast<uint32_t>(voice + 1)}};
        }
        int count = 0;
        const auto before = Clock::now();
        velocity->process(input.data(), voices, output.data(), count, voices, frames,
                          (block + 1) * frames / 24000.0, 24000.0, true);
        const auto elapsed = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - before);
        assert(count == voices);
        for (int voice = 0; voice < voices; ++voice) {
            const auto &got = output[voice];
            const auto &want = input[voice];
            assert(got.on && got.off == want.off && got.pitch == want.pitch &&
                   got.route.noteId == want.route.noteId && std::lround(got.vel * 127.0f) == 91);
        }
        if (block >= 0) timings[block] = elapsed.count();
    }
    std::sort(timings.begin(), timings.end());
    const auto p99 = timings[(blocks * 99 + 99) / 100 - 1];
    std::printf("{\"blocks\":%d,\"events\":%d,\"velocity\":91,"
                "\"process_p99_ns\":%lld,\"process_max_ns\":%lld}\n",
                blocks, blocks * voices, static_cast<long long>(p99),
                static_cast<long long>(timings.back()));
}
