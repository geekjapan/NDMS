// SPDX-License-Identifier: AGPL-3.0-only
//
// Plays short performances on a pinned instrument and writes what a listener and its card get.
// Usage: capture <kind> <scope values> <performances.txt> <capture.bin>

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
    assert(argc == 5);
    const int kind = std::stoi(argv[1]), scopeSize = std::stoi(argv[2]);
    nota::devices::registerBuiltinDevices();
    std::ifstream in(argv[3]);
    std::ofstream out(argv[4], std::ios::binary);
    auto word = [&](uint32_t value) { out.write(reinterpret_cast<const char*>(&value), 4); };
    auto floats = [&](const std::vector<float>& values) {
        out.write(reinterpret_cast<const char*>(values.data()), std::streamsize(values.size() * 4));
    };
    std::string name;
    double rate;
    while (in >> name >> rate) {
        const auto author = nota::dsp::DeviceRegistry::createInstrument(kind);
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

        const auto device = nota::dsp::DeviceRegistry::createInstrument(kind);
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
            if (playing != 2) device->setTransport(beat, samplesPerBeat, playing); // 2: the clock runs on
            for (const auto& [type, index, dimension, value] : events) {
                if (type == 0) device->noteOff(index);
                else if (type == 1) device->noteOn(index, value);
                else if (type == 2) device->allNotesOff();
                else if (type == 3) device->controller(index, value);
                else if (type == 4) device->noteExpression(index, dimension, value);
                else device->pluginParamSet(index, value);
            }
            std::vector<float> pcm(size_t(frames) * 2);
            device->render(pcm.data(), frames);
            std::vector<float> scope(static_cast<size_t>(scopeSize));
            assert(device->scopeRead(scope.data(), scopeSize) == scopeSize);
            if (frames <= 4096) floats(pcm); // longer blocks only pass time
            floats(scope);
        }
    }
}
