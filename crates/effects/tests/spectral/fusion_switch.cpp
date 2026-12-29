// SPDX-License-Identifier: AGPL-3.0-only
// Render synthetic switch fixtures with the pinned Nota Fusion sources.
#include "effects/fusion/Fusion.h"
#include <array>
#include <cstdio>
#include <utility>

int main() {
    constexpr int block = 64;
    struct Step { int algorithm, resolution, blocks; };
    constexpr Step steps[] = {
        {4, 1, 100}, {3, 0, 56}, {3, 2, 80}, {1, 2, 195},
        {0, 2, 8}, {1, 2, 6}, {8, 2, 110}, {4, 0, 215},
        {5, 2, 32}, {7, 1, 96}, {13, 0, 100}, {0, 0, 96},
        {10, 0, 12}, {0, 0, 32}, {14, 0, 32}
    };
    for (auto [aux, asymmetric] : {std::pair{false, true}, {true, true}, {false, false}, {true, false}}) {
        nota::devices::Fusion device;
        device.setSampleRate(48000, block);
        device.setParam(12, 1.0f);
        int sample = 0;
        for (const auto step : steps) {
            device.setParam(4, step.algorithm / 14.0f);
            device.setParam(5, step.resolution / 2.0f);
            for (int n = 0; n < step.blocks; ++n) {
                std::array<float, block * 2> a{}, b{};
                for (int i = 0; i < block; ++i) {
                    const int k = sample + i;
                    a[2*i] = (k * 17 % 73 - 36) / 256.0f;
                    if (asymmetric) a[2*i] += (k * 11 % 67 - 33) / 4096.0f;
                    a[2*i + 1] = (k * 13 % 51 - 25) / 256.0f;
                    b[2*i] = (k * 15 % 61 - 30) / 256.0f;
                    b[2*i + 1] = (k * 9 % 47 - 23) / 256.0f;
                }
                device.setTransport(sample / 24000.0, 24000.0, true);
                if (aux) device.setPreviewKey(b.data(), block);
                device.process(a.data(), block);
                if (std::fwrite(a.data(), sizeof(float), a.size(), stdout) != a.size()) return 1;
                sample += block;
            }
        }
    }
}
