// SPDX-License-Identifier: AGPL-3.0-only

#include <nota/devices/Register.h>
#include <nota/dsp/Device.h>
#include <nota/dsp/DeviceRegistry.h>

#include <array>
#include <bit>
#include <charconv>
#include <cmath>
#include <cstdlib>
#include <iostream>
#include <limits>
#include <string_view>

int main(int argc, char** argv) {
    static_assert(std::endian::native == std::endian::little);
    static_assert(sizeof(float) == 4 && std::numeric_limits<float>::is_iec559);
    if (argc != 2) return EXIT_FAILURE;
    const std::string_view arg(argv[1]);
    int kind;
    const auto end = arg.data() + arg.size();
    const auto parsed = std::from_chars(arg.data(), end, kind);
    if (parsed.ec != std::errc{} || parsed.ptr != end) return EXIT_FAILURE;
    const bool spectral = kind == 27 || kind == 29;
    if (!spectral && kind != 6 && kind != 8 && kind != 12 && kind != 17) return EXIT_FAILURE;
    constexpr int sampleRate = 48000;
    constexpr int blockSize = 128;
    constexpr int frames = 8192;
    nota::devices::registerBuiltinDevices();
    auto device = nota::dsp::DeviceRegistry::createAudioEffect(kind);
    if (!device) return EXIT_FAILURE;
    device->setSampleRate(sampleRate, blockSize);
    if (kind == 6) device->setParam(1, 6.0f);
    if (kind == 8) device->setParam(1, 0.55f);
    if (kind == 29) device->setRenderedSidechain(1, 0.0f, 1.0f);

    for (int start = 0; start < frames; start += blockSize) {
        std::array<float, 2 * blockSize> samples{}, sidechain{};
        for (int i = 0; i < blockSize; ++i) {
            const int frame = start + i;
            if (spectral) {
                if (frame >= 256 && frame < 4096) {
                    samples[2 * i] = (frame * 17 % 73 - 36) / 2048.0f;
                    samples[2 * i + 1] = (frame * 13 % 51 - 25) / 2048.0f;
                }
                if (frame == 2051) {
                    samples[2 * i] = 0.5f;
                    samples[2 * i + 1] = -0.375f;
                }
                if (kind == 29 && frame >= 256 && frame < 4096) {
                    sidechain[2 * i] = samples[2 * i] + (frame * 15 % 61 - 30) / 4096.0f;
                    sidechain[2 * i + 1] = samples[2 * i + 1] + (frame * 9 % 47 - 23) / 4096.0f;
                }
            } else if (frame < 6144) {
                samples[2 * i] = (frame * 17 % 113 - 56) / 4.0f;
                samples[2 * i + 1] = (frame * 13 % 97 - 48) / 4.0f;
            }
        }
        if (kind == 29) device->setSidechain(sidechain.data(), blockSize);
        nota::dsp::TransportInfo transport;
        transport.bpm = 120.0;
        transport.isPlaying = true;
        device->setTransportInfo(transport);
        device->setTransport(start / 24000.0, 24000.0, true);
        device->process(samples.data(), blockSize);
        for (float sample : samples) {
            if (!std::isfinite(sample)) return EXIT_FAILURE;
        }
        if (!std::cout.write(reinterpret_cast<const char*>(samples.data()), sizeof(samples))) {
            return EXIT_FAILURE;
        }
    }
    return std::cout.flush() ? EXIT_SUCCESS : EXIT_FAILURE;
}
