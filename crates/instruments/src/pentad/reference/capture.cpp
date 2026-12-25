// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"
#include <array>
#include <cassert>
#include <fstream>
#include <string>
using namespace nota::dsp;
int main(int argc, char** argv) {
    assert(argc == 2);
    nota::devices::registerBuiltinDevices();
    for (int kind : {9, 14}) {
        const std::string name = kind == 9 ? "operator" : "pentad";
        for (int scenario = 0; scenario < (kind == 9 ? 2 : 4); ++scenario) {
            auto instrument = DeviceRegistry::createInstrument(kind);
            assert(instrument);
            instrument->setSampleRate(scenario == 3 ? 96000 : 48000);
            instrument->setSleepMode(PluginSleepMode::Never);
            auto set = [&](const char* id, float value) {
                const int index = instrument->pluginParamIndexOfId(id);
                assert(index >= 0);
                instrument->pluginParamSet(index, value);
            };
            if (scenario == 1 && kind == 9) {
                set("algo", 0.5f); set("feedback", 0.15f); set("alevel", 0.23f);
                set("blevel", 0.48f); set("dsemi", 0.792f); set("drcurve", 0.82f);
                set("filtype", 0.5f); set("filkeytrk", 0.5f);
            } else if (scenario == 1) {
                set("oversample", 0.5f); set("oasync", 1.0f); set("oapulse", 1.0f);
                set("obtri", 1.0f); set("wmmix", 0.25f); set("modwheel", 0.35f);
                set("pmpwa", 1.0f); set("pmoscb", 0.15f); set("frcurve", 0.73f);
            } else if (scenario == 2 && kind == 14) {
                set("oversample", 1.0f); set("lfoamt", 0.3f);
                set("unison", 0.7f); set("polyphony", 0.4f); set("lowcomp", 1.0f);
            } else if (scenario == 3) {
                set("seed", 0.352f); set("lfoamt", 0.33f); set("lfosync", 1.0f);
                set("lforate", 0.8f); set("mixnoise", 0.1f); set("noisecolor", 1.0f);
                set("pmfilter", 1.0f); set("pmoscb", 0.25f);
                instrument->setTransport(3.125, 48000.0, true);
            }
            const auto state = instrument->getState();
            const std::string output = std::string(argv[1]) + "/" + name + std::to_string(scenario);
            std::ofstream(output + ".bin", std::ios::binary).write(reinterpret_cast<const char*>(state.data()), state.size());
            std::array<float, 2048> pcm{};
            instrument->render(pcm.data(), 17);
            instrument->noteOn(69, 91.0f / 127.0f);
            instrument->render(pcm.data() + 34, 256);
            instrument->noteOff(69);
            instrument->render(pcm.data() + 546, 751);
            std::ofstream(output + ".f32le", std::ios::binary).write(reinterpret_cast<const char*>(pcm.data()), sizeof(pcm));
        }
    }
}
