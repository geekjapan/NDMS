// SPDX-License-Identifier: AGPL-3.0-only
// Render one synthetic case with the pinned Nota Fusion sources, without any codec or engine library.
#include "effects/fusion/Fusion.h"
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>

// Integer noise shared with fusion_switch.rs. Bursts and silence exercise the detectors.
static float voice(uint32_t frame, uint32_t salt, uint32_t period) {
    const uint32_t noise = (frame * 1664525u + salt * 1013904223u) >> 24;
    const uint32_t cycle = frame % 9000u;
    if (cycle >= 7500u) return 0.0f;
    const float tone = (static_cast<float>(frame * salt % period) - static_cast<float>(period / 2)) / 256.0f;
    return cycle < 400u ? tone + (static_cast<float>(noise) - 127.5f) / 512.0f : tone;
}

int main(int argc, char** argv) {
    if (argc < 5 || (argc - 5) % 3 != 0) {
        std::fputs("usage: fusion_oracle RATE BLOCK FRAMES AUX [FRAME INDEX VALUE]...\n", stderr);
        return 2;
    }
    const int rate = std::atoi(argv[1]), block = std::atoi(argv[2]), frames = std::atoi(argv[3]);
    const bool aux = std::atoi(argv[4]) != 0;
    nota::devices::Fusion device;
    device.setSampleRate(rate, block);
    if (aux) device.setRenderedSidechain(1, -3.0f, 1.0f);
    int event = 5;
    for (int start = 0; start < frames;) {
        for (; event < argc && std::atoi(argv[event]) <= start; event += 3)
            device.setParam(std::atoi(argv[event + 1]), std::strtof(argv[event + 2], nullptr));
        int end = std::min(frames, start + block);
        if (event < argc) end = std::min(end, std::atoi(argv[event]));
        std::vector<float> audio, key;
        for (int i = start; i < end; ++i) {
            const auto frame = static_cast<uint32_t>(i);
            audio.push_back(voice(frame, 17, 73));
            audio.push_back(voice(frame, 13, 51));
            key.push_back(voice(frame + 3000u, 15, 61));
            key.push_back(voice(frame + 3000u, 9, 47));
        }
        device.setTransport(start * 2.0 / rate, rate / 2.0, true);
        if (aux) device.setSidechain(key.data(), end - start);
        device.process(audio.data(), end - start);
        if (std::fwrite(audio.data(), sizeof(float), audio.size(), stdout) != audio.size()) return 1;
        start = end;
    }
}
