// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/Device.h"
#include "nota/dsp/DeviceRegistry.h"

#include <algorithm>
#include <array>
#include <bit>
#include <cassert>
#include <chrono>
#include <cstdint>
#include <fstream>
#include <iostream>
#include <limits>
#include <string>
#include <vector>

namespace {
using Clock = std::chrono::steady_clock;

std::vector<float> read_samples(const std::string& path, size_t count) {
    std::vector<float> pcm(count);
    std::ifstream file(path, std::ios::binary);
    file.read(reinterpret_cast<char*>(pcm.data()), pcm.size() * sizeof(float));
    assert(file);
    assert(file.peek() == std::ifstream::traits_type::eof());
    return pcm;
}

void write_samples(const std::string& path, const std::vector<float>& pcm) {
    std::ofstream file(path, std::ios::binary);
    file.write(reinterpret_cast<const char*>(pcm.data()), pcm.size() * sizeof(float));
    file.close();
    assert(file);
}

struct Run {
    std::shared_ptr<nota::dsp::Device> effect;
    std::vector<float> pcm;
    std::vector<int64_t> timings;

    void process(size_t offset, int block, const float* key, const nota::dsp::TransportInfo& transport,
                 double samples_per_beat, bool measure) {
        const auto start = Clock::now();
        if (!effect->bypassed()) {
            effect->feedSidechain(key, key ? block : 0);
            effect->setTransport(transport.ppqPosition, samples_per_beat, transport.isPlaying);
            effect->setTransportInfo(transport);
            effect->process(pcm.data() + offset, block);
            effect->clearSavedKeys();
        }
        const auto ns = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start).count();
        if (measure) timings.push_back(ns);
    }

    void report(int64_t deadline) {
        auto sorted = timings;
        std::sort(sorted.begin(), sorted.end());
        std::cout << "{\"p99_ns\":" << sorted[(sorted.size() * 99 + 99) / 100 - 1]
                  << ",\"max_ns\":" << sorted.back()
                  << ",\"breaches\":" << std::count_if(sorted.begin(), sorted.end(), [deadline](auto ns) {
                         return ns > deadline;
                     })
                  << '}';
    }
};
}

int main(int argc, char** argv) {
    static_assert(std::endian::native == std::endian::little);
    static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);
    assert(argc == 9);
    const int kind = std::stoi(argv[1]);
    const int rate = std::stoi(argv[2]);
    const int block = std::stoi(argv[3]);
    const int warmup = std::stoi(argv[4]);
    const int draws = std::stoi(argv[5]);
    const int self_key = std::stoi(argv[6]);
    const std::string input_path = argv[7];
    const std::string prefix = argv[8];
    assert(rate == 48000 && block == 128 && warmup == 512 && draws == 2048);
    assert(self_key == 0 || self_key == 1);
    const auto input = read_samples(input_path, size_t(warmup + draws) * block * 2);
    nota::devices::registerBuiltinDevices();
    std::array<Run, 2> runs;
    for (size_t index = 0; index < runs.size(); ++index) {
        auto& run = runs[index];
        run.effect = nota::dsp::DeviceRegistry::createAudioEffect(kind);
        assert(run.effect && run.effect->builtinKind() == kind);
        const auto params = read_samples(prefix + "/params.f32le", run.effect->paramCount());
        for (int p = 0; p < run.effect->paramCount(); ++p) run.effect->setParam(p, params[p]);
        run.effect->paramsRestored(run.effect->paramCount());
        // Preparation must seed the requested settings, including Chamber's synchronous IR build.
        run.effect->setSampleRate(rate, block);
        run.effect->setBypassed(index == 0);
        if (self_key) run.effect->setRenderedSidechain(0, 0.0f, 1.0f);
        run.pcm = input;
        run.timings.reserve(draws);
    }

    auto& wet = runs[1];
    const int latency = wet.effect->latencySamples();
    constexpr double bpm = 120.0;
    const double samples_per_beat = rate * 60.0 / bpm;
    const std::vector<float> silence(block * 2, 0.0f);
    for (int draw = 0; draw < warmup + draws; ++draw) {
        const int frame = draw * block;
        const float* key = self_key ? (draw == 0 ? silence.data() : input.data() + (frame - block) * 2) : nullptr;
        const nota::dsp::TransportInfo transport {
            .bpm = bpm, .ppqPosition = frame / samples_per_beat,
            .timeInSeconds = double(frame) / rate, .timeInSamples = frame, .isPlaying = true,
        };
        for (int i = 0; i < 2; ++i) {
            runs[(draw + i) % 2].process(frame * 2, block, key, transport, samples_per_beat, draw >= warmup);
        }
    }
    assert(runs[0].pcm == input);
    assert(wet.effect->latencySamples() == latency);
    write_samples(prefix + "/original.f32le", wet.pcm);
    std::ofstream times(prefix + "/original-times.csv");
    times << "dry_ns,wet_ns\n";
    for (int draw = 0; draw < draws; ++draw)
        times << runs[0].timings[draw] << ',' << wet.timings[draw] << '\n';
    times.close();
    assert(times);
    if (kind == 22) {
        std::vector<float> wave(512);
        const int count = wet.effect->layerWave(3, wave.data(), wave.size());
        assert(count == static_cast<int>(wave.size()));
        write_samples(prefix + "/original-lens.f32le", wave);
    }
    const int64_t deadline = int64_t(block) * 1000000000 / rate;
    std::cout << "{\"latency_frames\":" << latency << ",\"dry\":";
    runs[0].report(deadline);
    std::cout << ",\"wet\":";
    wet.report(deadline);
    std::cout << "}\n";
}
