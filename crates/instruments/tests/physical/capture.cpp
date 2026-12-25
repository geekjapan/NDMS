// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"
#include "nota/dsp/rt/ExpressionTypes.h"

#include <array>
#include <cassert>
#include <fstream>
#include <span>
#include <string>

namespace {
template<typename T>
void write(const std::string& name, std::span<const T> samples) {
    std::ofstream out(name, std::ios::binary);
    out.write(reinterpret_cast<const char*>(samples.data()), samples.size_bytes());
    assert(out);
}

void tune(nota::dsp::Instrument& instrument, const char* id, float value) {
    const auto index = instrument.pluginParamIndexOfId(id);
    assert(index >= 0);
    instrument.pluginParamSet(index, value);
}
}

int main(int argc, char** argv) {
    assert(argc == 2);
    const std::string dir = argv[1];
    nota::devices::registerBuiltinDevices();
    for (bool dual : {false, true}) {
        auto instrument = nota::dsp::DeviceRegistry::createInstrument(2);
        assert(instrument);
        instrument->setSampleRate(48000);
        instrument->setSleepMode(nota::dsp::PluginSleepMode::Never);
        if (dual) {
            tune(*instrument, "r1type", 0.4f);
            tune(*instrument, "r2on", 1.0f);
            tune(*instrument, "r2type", 0.8f);
            tune(*instrument, "structure", 0.0f);
            tune(*instrument, "resmix", 0.66f);
            tune(*instrument, "noisevol", 0.45f);
            tune(*instrument, "noisetype", 1.0f);
            tune(*instrument, "noiseenv", 0.85f);
            tune(*instrument, "noiseenvexp", 1.0f);
            tune(*instrument, "mono", 1.0f);
            tune(*instrument, "pan", 0.35f);
        }
        const auto state = instrument->getState();
        const std::string name = dir + (dual ? "/serial" : "/default");
        write(name + ".bin", std::span<const uint8_t>(state));
        std::array<float, 2 * 2048> pcm{};
        instrument->render(pcm.data(), 17);
        instrument->noteOn(69, 91.0f / 127.0f);
        instrument->render(pcm.data() + 2 * 17, 256);
        instrument->noteOff(69);
        instrument->render(pcm.data() + 2 * 273, 211);
        if (dual) {
            instrument->noteOn(63, 96.0f / 127.0f);
            instrument->noteExpression(63, nota::dsp::ExprBend, -1.2f);
            instrument->noteExpression(63, nota::dsp::ExprPressure, 0.42f);
            instrument->noteExpression(63, nota::dsp::ExprSlide, 0.77f);
        }
        instrument->render(pcm.data() + 2 * 484, 481);
        if (dual) instrument->noteOff(63);
        instrument->render(pcm.data() + 2 * 965, 1083);
        write(name + ".f32le", std::span<const float>(pcm));
    }
}
