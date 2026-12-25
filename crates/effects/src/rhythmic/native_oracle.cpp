// SPDX-License-Identifier: AGPL-3.0-only
// Test driver for the separately built, pinned Nota C++ libraries.

#include <nota/devices/Register.h>
#include <nota/dsp/Device.h>
#include <nota/dsp/DeviceRegistry.h>

#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <vector>

template <class T> bool read(T& value) {
    return static_cast<bool>(std::cin.read(reinterpret_cast<char*>(&value), sizeof value));
}

int main(int argc, char** argv) {
    if (argc != 3) return EXIT_FAILURE;
    nota::devices::registerBuiltinDevices();
    auto device = nota::dsp::DeviceRegistry::createAudioEffect(std::atoi(argv[1]));
    if (!device) return EXIT_FAILURE;
    device->setSampleRate(std::atof(argv[2]), 1024);
    int32_t param_count;
    if (!read(param_count) || param_count < 0 || param_count > device->paramCount()) return EXIT_FAILURE;
    for (int32_t index = 0; index < param_count; ++index) {
        float value;
        if (!read(value)) return EXIT_FAILURE;
        device->setParam(index, value);
    }
    const int32_t latency = device->latencySamples();
    std::cout.write(reinterpret_cast<const char*>(&latency), sizeof latency);
    int32_t frames;
    while (read(frames)) {
        if (frames < 1 || frames > 1024) return EXIT_FAILURE;
        nota::dsp::TransportInfo info;
        int32_t sidechain;
        float gain;
        if (!read(info.bpm) || !read(info.ppqPosition) || !read(info.tsNum) || !read(info.tsDenom) ||
            !read(sidechain) || !read(gain)) {
            return EXIT_FAILURE;
        }
        info.isPlaying = true;
        device->setTransportInfo(info);
        device->setTransport(info.ppqPosition, std::atof(argv[2]) * 60.0 / info.bpm, true);
        std::vector<float> stereo(static_cast<size_t>(frames) * 2);
        std::vector<float> key(stereo.size());
        const auto bytes = static_cast<std::streamsize>(stereo.size() * sizeof(float));
        if (!std::cin.read(reinterpret_cast<char*>(stereo.data()), bytes)) return EXIT_FAILURE;
        if (sidechain && !std::cin.read(reinterpret_cast<char*>(key.data()), bytes)) return EXIT_FAILURE;
        device->setRenderedSidechain(sidechain ? 1 : -1, gain, 1.0f);
        device->setSidechain(sidechain ? key.data() : nullptr, sidechain ? frames : 0);
        device->process(stereo.data(), frames);
        std::cout.write(reinterpret_cast<const char*>(stereo.data()), bytes);
    }
    return std::cin.eof() && std::cout ? EXIT_SUCCESS : EXIT_FAILURE;
}
