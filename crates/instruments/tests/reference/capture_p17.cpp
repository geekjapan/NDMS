// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"

#include <array>
#include <cassert>
#include <fstream>
#include <span>
#include <string>

namespace {
template <typename T>
void write(const std::string& filename, std::span<const T> data) {
    std::ofstream file(filename, std::ios::binary);
    file.write(reinterpret_cast<const char*>(data.data()), data.size_bytes());
    assert(file);
}

void capture(const std::string& filename, int kind) {
    auto instrument = nota::dsp::DeviceRegistry::createInstrument(kind);
    assert(instrument && instrument->kind() == kind);
    instrument->setSampleRate(48000);
    instrument->setSleepMode(nota::dsp::PluginSleepMode::Never);
    auto state = instrument->getState();
    write(filename + ".bin", std::span<const uint8_t>(state));

    std::array<float, 2 * 1024> output{};
    instrument->render(output.data(), 17);
    instrument->noteOn(57, 91.0f / 127.0f);
    instrument->render(output.data() + 2 * 17, 256);
    instrument->noteOff(57);
    instrument->render(output.data() + 2 * 273, 751);
    write(filename + ".f32le", std::span<const float>(output));
}
void capture_modulated_volt(const std::string& filename) {
    auto instrument = nota::dsp::DeviceRegistry::createInstrument(6);
    assert(instrument);
    instrument->setSampleRate(48000);
    instrument->setSleepMode(nota::dsp::PluginSleepMode::Never);
    const auto tune = [&](const std::string& id, float value) {
        const int index = instrument->pluginParamIndexOfId(id);
        assert(index >= 0);
        instrument->pluginParamSet(index, value);
    };
    tune("univoices", 1.0f);
    tune("unispread", 0.8f);
    tune("osc2route", 0.85f);
    tune("osc2wave", 1.0f / 3.0f);
    tune("osc2pw", 0.33f);
    tune("amp2level", 0.72f);
    tune("fil1slope", 1.0f);
    tune("fil2type", 1.0f / 3.0f);
    tune("fil1tof2", 0.26f);
    tune("fildrive", 0.21f);
    tune("drive", 0.25f);
    tune("lfo1sync", 3.0f / 7.0f);
    tune("lfo1shape", 2.0f / 3.0f);
    tune("fil1lfo", 0.58f);
    tune("noise", 0.1f);
    tune("mtx2_2", 0.61f);
    tune("mtx6_4", 0.71f);
    tune("mac0val", 0.78f);
    tune("mac0amt", 0.63f);
    tune("mac0dest", 6.0f / 11.0f);
    auto state = instrument->getState();
    write(filename + ".bin", std::span<const uint8_t>(state));

    std::array<float, 2 * 1024> output{};
    instrument->setTransport(1.5, 24000.0, true);
    instrument->render(output.data(), 17);
    instrument->noteOn(57, 91.0f / 127.0f);
    instrument->noteExpression(57, 1, 0.75f);
    instrument->render(output.data() + 2 * 17, 113);
    instrument->controller(1, 63.0f / 127.0f);
    instrument->render(output.data() + 2 * 130, 143);
    instrument->noteOff(57);
    instrument->render(output.data() + 2 * 273, 751);
    write(filename + ".f32le", std::span<const float>(output));
}

}

int main(int argc, char** argv) {
    assert(argc == 2);
    const std::string directory = argv[1];
    nota::devices::registerBuiltinDevices();
    capture(directory + "/bass", 7);
    capture(directory + "/volt", 6);
    capture_modulated_volt(directory + "/volt_modulated");
}
