// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/devices/racks/DrumRack.h"
#include "nota/devices/racks/RackInstrument.h"
#include "nota/media/SampleBuffer.h"

#include <array>
#include <cassert>
#include <fstream>
#include <iterator>
#include <memory>
#include <span>
#include <string>
#include <vector>

namespace {
template<typename T>
void write(const std::string& path, std::span<const T> data) {
    std::ofstream file(path, std::ios::binary);
    file.write(reinterpret_cast<const char*>(data.data()), data.size_bytes());
    assert(file);
}

void synth(nota::devices::RackInstrument& rack, const std::string& dir) {
    assert(rack.addChain(0) == 0);
    assert(rack.addChain(0) == 1);
    rack.setSampleRate(48000.0);
    rack.setChainZone(0, 0, 59, 0, 127);
    rack.setChainZone(1, 60, 127, 0, 127);
    rack.setChainPan(0, -1.0f);
    rack.setChainPan(1, 1.0f);
    rack.setChainGain(1, 0.7f);
    rack.setRackVolume(0.8f);
    rack.macroSet(0, 0.6f);
    rack.addMacroMapping(0, 0, -1, 0, 0.3f, 0.9f);
    rack.addMacroMapping(0, 1, -1, 0, 0.2f, 0.8f);
    const auto state = rack.getState();
    write(dir + "/instrument-v11.bin", std::span<const uint8_t>(state));
    std::array<float, 2 * 512> frames{};
    rack.render(frames.data(), 17);
    rack.noteOn(59, 100.0f / 127.0f);
    rack.render(frames.data() + 34, 64);
    rack.noteOn(60, 91.0f / 127.0f);
    rack.render(frames.data() + 162, 136);
    rack.noteOff(59);
    rack.noteOff(60);
    rack.render(frames.data() + 434, 295);
    write(dir + "/instrument-v11.f32le", std::span<const float>(frames));
}

void drums(nota::devices::RackInstrument& rack, const std::string& dir) {
    assert(rack.addChain(4) == 0);
    auto* drums = dynamic_cast<nota::devices::DrumRack*>(rack.chainInstrument(0));
    assert(drums);
    rack.setSampleRate(48000.0);
    for (int pad = 0; pad != 2; ++pad) {
        assert(drums->addChain(1) == pad);
        auto sample = std::make_shared<nota::media::SampleBuffer>();
        sample->channels = pad + 1;
        sample->frames = 512;
        sample->sourceSampleRate = 48000;
        sample->samples.resize(sample->frames * sample->channels);
        for (const int frame : {0, 37, 89, 173, 271, 463}) {
            sample->samples[frame * sample->channels] = pad ? -0.55f : 0.52f;
            if (pad) sample->samples[frame * 2 + 1] = 0.25f;
        }
        assert(drums->setChainInstrumentSample(pad, sample, 36 + pad * 2, false));
        drums->setChainTriggerNote(pad, 36 + pad * 2);
        drums->setChainPan(pad, pad ? 0.6f : -0.3f);
        drums->setChainChoke(pad, 1);
        drums->setChainDecay(pad, 0.4f);
    }
    rack.setChainZone(0, 36, 38, 0, 127);
    const auto state = rack.getState();
    write(dir + "/drum-v11.bin", std::span<const uint8_t>(state));
    std::array<float, 2 * 512> frames{};
    rack.render(frames.data(), 5);
    rack.noteOn(36, 100.0f / 127.0f);
    rack.render(frames.data() + 10, 3);
    rack.noteOff(36);
    rack.render(frames.data() + 16, 64);
    rack.noteOn(38, 91.0f / 127.0f);
    rack.render(frames.data() + 144, 4);
    rack.noteOff(38);
    rack.render(frames.data() + 152, 436);
    write(dir + "/drum-v11.f32le", std::span<const float>(frames));
}

void legacy(nota::devices::RackInstrument& rack, const std::string& dir) {
    std::ifstream input(dir + "/instrument-v8.bin", std::ios::binary);
    const std::vector<uint8_t> state(std::istreambuf_iterator<char>{input}, {});
    assert(!state.empty());
    rack.setSampleRate(48000.0);
    rack.setState(state.data(), static_cast<int>(state.size()));
    std::array<float, 2 * 512> frames{};
    rack.render(frames.data(), 17);
    rack.noteOn(60, 100.0f / 127.0f);
    rack.render(frames.data() + 34, 200);
    rack.noteOff(60);
    rack.render(frames.data() + 434, 295);
    write(dir + "/instrument-v8.f32le", std::span<const float>(frames));
}
}

int main(int argc, char** argv) {
    assert(argc == 2);
    nota::devices::registerBuiltinDevices();
    nota::devices::RackInstrument first;
    synth(first, argv[1]);
    nota::devices::RackInstrument second;
    drums(second, argv[1]);
    nota::devices::RackInstrument archived;
    legacy(archived, argv[1]);
}
