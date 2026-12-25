// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"

#include <array>
#include <cassert>
#include <fstream>
#include <span>
#include <string>

template<typename T>
void write(const std::string& name, std::span<const T> data) {
    std::ofstream out(name, std::ios::binary);
    out.write(reinterpret_cast<const char*>(data.data()), data.size_bytes());
    assert(out);
}

void parameter(nota::dsp::Instrument& instrument, const char* id, float value) {
    const auto index = instrument.pluginParamIndexOfId(id);
    assert(index >= 0);
    instrument.pluginParamSet(index, value);
}

int main(int argc, char** argv) {
    assert(argc == 2);
    nota::devices::registerBuiltinDevices();
    for (const auto& [kind, name] : {std::pair{13, "monolith"}, {15, "consort"}, {16, "keys"}}) {
        for (bool alternate : {false, true}) {
            auto instrument = nota::dsp::DeviceRegistry::createInstrument(kind);
            assert(instrument);
            instrument->setSampleRate(48000);
            instrument->setSleepMode(nota::dsp::PluginSleepMode::Never);
            if (alternate) {
                if (kind == 13) {
                    parameter(*instrument, "o2wave", 0.6f);
                    parameter(*instrument, "mix2on", 1.0f);
                    parameter(*instrument, "unison", 0.5f);
                    parameter(*instrument, "decayon", 1.0f);
                    parameter(*instrument, "arcurve", 0.2f);
                } else if (kind == 15) {
                    parameter(*instrument, "truepoly", 1.0f);
                    parameter(*instrument, "o2sync", 1.0f);
                    parameter(*instrument, "o2freq", 0.85f);
                    parameter(*instrument, "o2wave", 0.66f);
                    parameter(*instrument, "filtmode", 1.0f);
                    parameter(*instrument, "c1src", 1.0f / 63.0f);
                    parameter(*instrument, "c1dst", 10.0f / 63.0f);
                    parameter(*instrument, "c1amt", 0.9f);
                } else {
                    parameter(*instrument, "model", 1.0f);
                    parameter(*instrument, "cab", 2.0f / 3.0f);
                    parameter(*instrument, "phaseron", 1.0f);
                    parameter(*instrument, "tremon", 1.0f);
                    parameter(*instrument, "choruson", 1.0f);
                }
            }
            const std::string path = std::string(argv[1]) + "/" + name + (alternate ? "-alternate" : "");
            const auto state = instrument->getState();
            write(path + ".bin", std::span<const uint8_t>(state));
            std::array<float, 2 * 1024> out{};
            instrument->render(out.data(), 17);
            instrument->noteOn(57, 91.0f / 127.0f);
            instrument->render(out.data() + 2 * 17, 256);
            instrument->noteOff(57);
            instrument->render(out.data() + 2 * 273, 751);
            write(path + ".f32le", std::span<const float>(out));
        }
    }

    auto instrument = nota::dsp::DeviceRegistry::createInstrument(15);
    assert(instrument);
    instrument->setSampleRate(48000);
    instrument->setSleepMode(nota::dsp::PluginSleepMode::Never);
    parameter(*instrument, "seqmode", 0.5f);
    parameter(*instrument, "seqrate", 1.0f);
    parameter(*instrument, "seqlen", 3.0f / 15.0f);
    parameter(*instrument, "st1", 1.0f / 3.0f);
    parameter(*instrument, "st2", 2.0f / 3.0f);
    parameter(*instrument, "st3", 1.0f);
    parameter(*instrument, "sp3", 0.5f);
    parameter(*instrument, "sp4", 0.5f);
    parameter(*instrument, "dlymix", 0.75f);
    parameter(*instrument, "dlytime", 0.0f);
    parameter(*instrument, "dlyspacing", 0.5f);
    parameter(*instrument, "dlydigital", 1.0f);
    instrument->setTransport(0.0, 2048.0, true);
    const std::string path = std::string(argv[1]) + "/consort-sequence";
    const auto state = instrument->getState();
    write(path + ".bin", std::span<const uint8_t>(state));
    std::array<float, 2 * 2048> out{};
    instrument->render(out.data(), 17);
    instrument->noteOn(57, 91.0f / 127.0f);
    instrument->render(out.data() + 2 * 17, 1000);
    instrument->noteOff(57);
    instrument->render(out.data() + 2 * 1017, 1031);
    write(path + ".f32le", std::span<const float>(out));
}
