// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"

#include <array>
#include <cassert>
#include <fstream>
#include <span>
#include <string>

template <typename T>
void write(const std::string& filename, std::span<const T> data) {
    std::ofstream file(filename, std::ios::binary);
    file.write(reinterpret_cast<const char*>(data.data()), data.size_bytes());
    assert(file);
}

void set(nota::dsp::Instrument& device, const char* id, float value) {
    const int index = device.pluginParamIndexOfId(id);
    assert(index >= 0);
    device.pluginParamSet(index, value);
}

int main(int argc, char** argv) {
    assert(argc == 2);
    nota::devices::registerBuiltinDevices();
    for (const int profile : {0, 1, 2, 3}) {
        const bool morph = profile == 1;
        const bool fx = profile == 2;
        const bool sequence = profile == 3;
        const std::string stem = std::string(argv[1]) + (morph ? "/morph" : fx ? "/inserts" : sequence ? "/sequence" : "/twin");
        const auto device = nota::dsp::DeviceRegistry::createInstrument(18);
        device->setSampleRate(morph ? 96000 : 48000);
        if (morph) {
            set(*device, "lo.morph", 0.8f);
            set(*device, "lo.a.aenvs", 0.8f);
            set(*device, "lo.b.o1wave", 0.15f);
            set(*device, "lo.b.o2wave", 0.9f);
            set(*device, "lo.b.o2level", 0.4f);
            set(*device, "lo.b.o2coarse", 0.75f);
            set(*device, "lo.b.o2bal", 0.2f);
            set(*device, "lo.b.ldcut", 0.55f);
            set(*device, "lo.b.mmcut", 0.65f);
            set(*device, "lo.b.mmres", 0.3f);
            set(*device, "lo.b.route", 0.4f);
            set(*device, "lo.b.drive", 0.2f);
            set(*device, "lo.b.fm21", 0.2f);
            set(*device, "lo.b.fmfilt", 0.5f);
            set(*device, "lo.b.aenvexp", 0.0f);
        }
        if (fx) {
            set(*device, "lo.a.dlyon", 1.0f);
            set(*device, "lo.a.dlysync", 0.0f);
            set(*device, "lo.a.dlytime", 0.01f);
            set(*device, "lo.a.dlymix", 0.45f);
            set(*device, "lo.a.modfxon", 1.0f);
            set(*device, "lo.a.modfxmix", 0.35f);
            set(*device, "lo.a.revon", 1.0f);
            set(*device, "lo.a.revmix", 0.2f);
        }
        if (sequence) set(*device, "seq.on", 1.0f);
        auto state = device->getState();
        if (sequence) {
            const size_t pattern = 12 + 4 * 1001 + 4;
            state[pattern] = 16;
            const std::array<uint8_t, 9> step{1, 69, 0, 0, 0, 0, 0, 91, 36};
            for (size_t i = 0; i < step.size(); ++i) state[pattern + 1 + i] = step[i];
            const size_t lane = pattern + 1 + 64 * 9;
            const uint16_t cutoff = device->pluginParamIndexOfId("lo.a.ldcut");
            state[lane] = static_cast<uint8_t>(cutoff);
            state[lane + 1] = static_cast<uint8_t>(cutoff >> 8);
            state[lane + 2] = 1;
            state[lane + 3] = 0;
            state[lane + 4] = 128;
            state[lane + 5] = 0;
            state[lane + 6] = 192;
            device->setState(state.data(), static_cast<int32_t>(state.size()));
        }
        write(stem + ".bin", std::span<const uint8_t>(state));
        std::array<float, 2 * 2048> samples{};
        if (sequence) {
            device->setTransport(0.0, 1800.0, true);
            device->render(samples.data(), 2048);
        } else {
            device->render(samples.data(), 17);
            device->noteOn(69, 91.0f / 127.0f);
            device->render(samples.data() + 34, 768);
            device->noteOff(69);
            device->render(samples.data() + 1570, 1263);
        }
        write(stem + ".f32le", std::span<const float>(samples));
    }
}
