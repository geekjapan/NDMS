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
    for (bool cluster : {false, true}) {
        auto instrument = nota::dsp::DeviceRegistry::createInstrument(8);
        assert(instrument);
        instrument->setSampleRate(48000);
        instrument->setSleepMode(nota::dsp::PluginSleepMode::Never);
        if (cluster) {
            tune(*instrument, "balls", 1.0f);
            tune(*instrument, "rate", 0.0f);
            tune(*instrument, "division", 1.0f);
            tune(*instrument, "motion", 1.0f);
            tune(*instrument, "quantize", 1.0f);
            tune(*instrument, "chordsort", 1.0f);
            tune(*instrument, "spread", 0.87f);
            tune(*instrument, "wave", 1.0f);
            tune(*instrument, "fm", 0.55f);
            tune(*instrument, "firstnote", 1.0f);
            tune(*instrument, "scalemode", 1.0f);
            tune(*instrument, "reset", 1.0f);
        }
        const auto state = instrument->getState();
        const std::string name = dir + (cluster ? "/cluster" : "/default");
        write(name + ".bin", std::span<const uint8_t>(state));
        std::array<float, 2 * 4096> pcm{};
        instrument->setTransport(0.0, cluster ? 512.0 : 12000.0, true);
        instrument->render(pcm.data(), 17);
        instrument->noteOn(69, 91.0f / 127.0f);
        if (cluster) {
            instrument->noteOn(61, 1.0f);
            instrument->noteOn(62, 1.0f);
            instrument->noteOn(63, 1.0f);
            instrument->noteOn(67, 1.0f);
        }
        instrument->render(pcm.data() + 2 * 17, 1007);
        if (cluster) instrument->setTransport(2.0, 241.0, true);
        instrument->render(pcm.data() + 2 * 1024, 2400);
        instrument->noteOff(69);
        if (cluster) {
            for (const int pitch : {61, 62, 63, 67}) instrument->noteOff(pitch);
        }
        instrument->render(pcm.data() + 2 * 3424, 672);
        write(name + ".f32le", std::span<const float>(pcm));
    }
}
