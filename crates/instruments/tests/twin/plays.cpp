// SPDX-License-Identifier: AGPL-3.0-only
//
// Plays plays.txt on the pinned Twin and writes what a listener and its card get.
// Usage: plays <plays.txt> <plays.bin>

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"

#include <cassert>
#include <cstdint>
#include <fstream>
#include <string>
#include <vector>

struct Event {
    int kind, index, dimension;
    float value;
};

int main(int argc, char** argv) {
    assert(argc == 3);
    nota::devices::registerBuiltinDevices();
    std::ifstream in(argv[1]);
    std::ofstream out(argv[2], std::ios::binary);
    auto word = [&](uint32_t value) { out.write(reinterpret_cast<const char*>(&value), 4); };
    auto floats = [&](const std::vector<float>& values) {
        out.write(reinterpret_cast<const char*>(values.data()), std::streamsize(values.size() * 4));
    };
    std::string name;
    double rate;
    while (in >> name >> rate) {
        const auto author = nota::dsp::DeviceRegistry::createInstrument(18);
        size_t count;
        in >> count;
        for (std::string id; count-- > 0;) {
            float value;
            in >> id >> value;
            const int index = author->pluginParamIndexOfId(id);
            assert(index >= 0);
            author->pluginParamSet(index, value);
        }
        in >> count;
        while (count-- > 0) {
            int action, detail;
            float value;
            in >> action >> detail >> value;
            author->action(action, detail, value);
        }
        const auto state = author->getState();
        word(uint32_t(state.size()));
        out.write(reinterpret_cast<const char*>(state.data()), std::streamsize(state.size()));

        const auto device = nota::dsp::DeviceRegistry::createInstrument(18);
        device->setSampleRate(rate);
        device->setState(state.data(), int32_t(state.size()));
        in >> count;
        while (count-- > 0) {
            double beat, samplesPerBeat;
            int playing, frames;
            size_t size;
            in >> beat >> samplesPerBeat >> playing >> frames >> size;
            std::vector<Event> events(size);
            for (auto& event : events) in >> event.kind >> event.index >> event.dimension >> event.value;
            device->setTransport(beat, samplesPerBeat, playing);
            for (const auto& [kind, index, dimension, value] : events) {
                if (kind == 0) device->noteOff(index);
                else if (kind == 1) device->noteOn(index, value);
                else if (kind == 2) device->allNotesOff();
                else if (kind == 3) device->controller(index, value);
                else if (kind == 4) device->noteExpression(index, dimension, value);
                else device->pluginParamSet(index, value);
            }
            std::vector<float> pcm(size_t(frames) * 2);
            device->render(pcm.data(), frames);
            std::vector<float> scope(38);
            assert(device->scopeRead(scope.data(), 38) == 38);
            floats(pcm);
            floats(scope);
        }
    }
}
