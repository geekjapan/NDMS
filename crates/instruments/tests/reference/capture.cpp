// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"
#include "nota/dsp/capabilities/ISampleInstrument.h"
#include "nota/media/SampleBuffer.h"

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

void tune(nota::dsp::Instrument& instrument, const std::string& id, float value) {
    const auto index = instrument.pluginParamIndexOfId(id);
    assert(index >= 0);
    instrument.pluginParamSet(index, value);
}
}

int main(int argc, char** argv) {
    assert(argc == 2);
    const std::string directory = argv[1];
    nota::devices::registerBuiltinDevices();

    auto synth = nota::dsp::DeviceRegistry::createInstrument(0);
    assert(synth);
    synth->setSampleRate(48000);
    synth->setSleepMode(nota::dsp::PluginSleepMode::Never);
    auto state = synth->getState();
    write(directory + "/synth.bin", std::span<const uint8_t>(state));
    std::array<float, 2 * 1024> saw{};
    synth->render(saw.data(), 17);
    synth->noteOn(69, 91.0f / 127.0f);
    synth->render(saw.data() + 2 * 17, 256);
    synth->noteOff(69);
    synth->render(saw.data() + 2 * 273, 751);
    write(directory + "/synth.f32le", std::span<const float>(saw));

    auto sampler = nota::dsp::DeviceRegistry::createInstrument(1);
    assert(sampler);
    auto* sampleInstrument = dynamic_cast<nota::dsp::capabilities::ISampleInstrument*>(sampler.get());
    assert(sampleInstrument);
    auto sample = std::make_shared<nota::media::SampleBuffer>();
    sample->channels = 2;
    sample->frames = 128;
    sample->sourceSampleRate = 48000;
    sample->samples.resize(2 * sample->frames);
    for (const int index : {31, 32, 47, 95, 96}) {
        sample->samples[2 * index] = 0.5f;
        sample->samples[2 * index + 1] = -0.25f;
    }
    sampleInstrument->setSample(sample, 60, false);
    sampler->setSampleRate(48000);
    tune(*sampler, "start", 0.25f);
    tune(*sampler, "end", 0.75f);
    state = sampler->getState();
    write(directory + "/sampler.bin", std::span<const uint8_t>(state));
    std::array<float, 2 * 96> impulses{};
    sampler->render(impulses.data(), 5);
    sampler->noteOn(60, 1.0f);
    sampler->render(impulses.data() + 10, 91);
    write(directory + "/sampler.f32le", std::span<const float>(impulses));
    write(directory + "/impulses.f32le", std::span<const float>(sample->samples));
}
