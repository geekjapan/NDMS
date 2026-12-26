// SPDX-License-Identifier: AGPL-3.0-only

#include <nota/devices/Register.h>
#include <nota/dsp/Device.h>
#include <nota/dsp/DeviceRegistry.h>

#include <algorithm>
#include <array>
#include <bit>
#include <charconv>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <limits>
#include <string_view>

template <class T> bool parse_integer(std::string_view text, T& value) {
    const auto end = text.data() + text.size();
    const auto result = std::from_chars(text.data(), end, value);
    return result.ec == std::errc{} && result.ptr == end;
}

int main(int argc, char** argv) {
    static_assert(std::endian::native == std::endian::little);
    static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);

    int32_t kind, rate, scenario;
    uint32_t count;
    if (argc < 5 || (argc - 5) % 2 != 0 ||
        !parse_integer(argv[1], kind) || (kind != 2 && kind != 3 && kind != 20) ||
        !parse_integer(argv[2], rate) || rate <= 0 ||
        !parse_integer(argv[3], count) || count == 0 ||
        !parse_integer(argv[4], scenario) || scenario < 0 || scenario > 2) {
        std::cerr << "usage: native_oracle KIND RATE FRAMES SCENARIO [INDEX VALUE]...\n";
        return EXIT_FAILURE;
    }

    constexpr int32_t block_size = 128;
    nota::devices::registerBuiltinDevices();
    auto device = nota::dsp::DeviceRegistry::createAudioEffect(kind);
    if (!device) return EXIT_FAILURE;
    for (int arg = 5; arg < argc; arg += 2) {
        int32_t index;
        char* end;
        const float value = std::strtof(argv[arg + 1], &end);
        if (!parse_integer(argv[arg], index) || index < 0 || index >= device->paramCount() ||
            end == argv[arg + 1] || *end != '\0' || !std::isfinite(value) ||
            value < 0.0f || value > 1.0f) {
            std::cerr << "invalid normalized parameter override\n";
            return EXIT_FAILURE;
        }
        device->setParam(index, value);
    }

    // Chamber builds the initial convolution kernel from the prepared parameters.
    device->setSampleRate(rate, block_size);

    // Match the synthetic input and block transport in delay.rs::render.
    for (uint32_t start = 0; start < count;) {
        const uint32_t frames = std::min<uint32_t>(block_size, count - start);
        std::array<float, block_size * 2> stereo{};
        for (uint32_t frame = 0; frame < frames; ++frame) {
            const uint32_t offset = start + frame;
            if (offset == 0 || (scenario >= 1 && offset == 65536)) {
                stereo[2 * frame] = 0.5f;
                stereo[2 * frame + 1] = -0.125f;
            }
            if (scenario == 2 && offset >= 4096 && offset < 8192) {
                const uint32_t state = offset * 1664525u + 1013904223u;
                stereo[2 * frame] += (static_cast<float>((state >> 16) & 255) - 127.5f) / 256.0f;
                stereo[2 * frame + 1] += (static_cast<float>((state >> 24) & 255) - 127.5f) / 256.0f;
            }
        }
        nota::dsp::TransportInfo transport;
        transport.bpm = scenario == 2 && start >= 4096 ? 87.0 : 120.0;
        transport.isPlaying = true;
        device->setTransportInfo(transport);
        device->setTransport(0.0, rate * 60.0 / transport.bpm, true);
        device->process(stereo.data(), static_cast<int32_t>(frames));
        if (!std::cout.write(reinterpret_cast<const char*>(stereo.data()), frames * 2 * sizeof(float))) {
            return EXIT_FAILURE;
        }
        start += frames;
    }
    return std::cout.flush() ? EXIT_SUCCESS : EXIT_FAILURE;
}
