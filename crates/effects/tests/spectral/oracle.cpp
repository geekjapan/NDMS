// SPDX-License-Identifier: AGPL-3.0-only
// Uses the Nota native device API. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#include <array>
#include <bit>
#include <cmath>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include <nota/dsp/Device.h>
#include <nota/dsp/DeviceRegistry.h>

namespace nota::devices { void registerBuiltinDevices(); }

namespace {
using nota::dsp::Device;
constexpr int sampleRate = 48000;
constexpr int blockSize = 128;
constexpr int strataRecordFrames = 1024;
constexpr double samplesPerBeat = sampleRate / 2.0;

enum class Schedule { Plain, Strata, Fusion };

void capture(const std::filesystem::path& directory, const std::string& label,
             Device& device, Schedule schedule = Schedule::Plain) {
    static_assert(std::endian::native == std::endian::little);
    static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);

    const bool strata = schedule == Schedule::Strata;
    const bool fusion = schedule == Schedule::Fusion;
    const int frames = fusion ? 16384 : 4096;
    std::vector<float> signal(2 * frames);
    std::vector<float> key(fusion ? 2 * frames : 0);
    for (int i = 0; i < frames; ++i) {
        signal[2 * i] = (i * 17 % 73 - 36) / 128.0f;
        signal[2 * i + 1] = (i * 13 % 51 - 25) / 128.0f;
        if (fusion) {
            key[2 * i] = (i * 15 % 61 - 30) / 128.0f;
            key[2 * i + 1] = (i * 9 % 47 - 23) / 128.0f;
        }
    }
    if (fusion) device.setRenderedSidechain(1, -3.0f, 1.0f);
    for (int start = 0; start < frames; start += blockSize) {
        if (strata && start == strataRecordFrames) device.deviceAction(2, 0, 0.0f);
        if (fusion) device.setSidechain(key.data() + 2 * start, blockSize);
        const int transportFrame = strata && start >= strataRecordFrames
            ? start - strataRecordFrames : start;
        device.setTransport(transportFrame / samplesPerBeat, samplesPerBeat, true);
        device.process(signal.data() + 2 * start, blockSize);
    }

    const auto path = directory / (label + ".pcm");
    for (float sample : signal) {
        if (!std::isfinite(sample)) throw std::runtime_error("Non-finite output for " + label);
    }
    std::ofstream file(path, std::ios::binary);
    file.write(reinterpret_cast<const char*>(signal.data()), signal.size() * sizeof(float));
    file.close();
    if (!file) throw std::runtime_error("Could not write " + path.string());
}

auto prepare(int kind) {
    auto device = nota::dsp::DeviceRegistry::createAudioEffect(kind);
    if (!device) throw std::runtime_error("Could not create kind " + std::to_string(kind));
    device->setSampleRate(sampleRate, 4096);
    return device;
}
}  // namespace

int main(int argc, char** argv) try {
    if (argc != 2 || !std::filesystem::is_directory(argv[1])) {
        std::cerr << "usage: spectral-oracle EXISTING_OUTPUT_DIRECTORY\n";
        return 2;
    }
    const std::filesystem::path output = argv[1];
    nota::devices::registerBuiltinDevices();

    // The parameters and action schedule mirror tests/spectral.rs.
    auto strata = prepare(15);
    strata->setParam(3, 0.0f);
    strata->deviceAction(0, 0, 0.0f);
    capture(output, "strata", *strata, Schedule::Strata);

    auto prism = prepare(21);
    prism->setParam(6, 0.6f);
    capture(output, "prism", *prism);
    capture(output, "lens", *prepare(22));
    capture(output, "vocoder", *prepare(26));

    const std::array<std::vector<std::pair<int, float>>, 4> shifterParams {{
        {{1, 0.75f}, {6, 0.1f}},
        {{0, 0.5f}, {3, 0.65f}},
        {{0, 1.0f}, {3, 0.65f}, {30, 1.0f}},
        {{0, 1.0f}, {3, 0.65f}, {7, 1.0f}, {9, 0.1f}, {12, 0.45f},
         {18, 0.4f}, {14, 1.0f}, {25, 1.0f}, {29, 0.25f}},
    }};
    for (std::size_t mode = 0; mode < shifterParams.size(); ++mode) {
        auto device = prepare(30);
        for (auto [index, value] : shifterParams[mode]) device->setParam(index, value);
        capture(output, "shifter-" + std::to_string(mode), *device);
    }

    for (int mode = 0; mode <= 45; ++mode) {
        auto device = prepare(29);
        if (mode != 45) {
            const std::array<float, 39> parameters {
                0.5f, 0.5f, 0.64f, 0.35f,
                static_cast<float>(mode % 15) / 14.0f,
                static_cast<float>(mode / 15) / 2.0f,
                0.65f, 0.5f, 0.5f, 0.35f, 0.45f, 0.6f, 1.0f, 0.0f, 0.45f,
                0.9f, 0.7f, 1.0f, 0.75f, 1.0f, 5.0f / 6.0f, 0.0f, 0.0f,
                0.3f, 0.7f, 0.0f, 0.0f, 0.0f, 0.0f, 1.0f, 0.6f, 0.0f,
                0.0f, 0.0f, 1.0f, 1.0f, 0.5f, 1.0f, 0.0f,
            };
            for (std::size_t i = 0; i < parameters.size(); ++i) device->setParam(i, parameters[i]);
        }
        capture(output, "fusion-" + std::to_string(mode), *device, Schedule::Fusion);
    }
} catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
