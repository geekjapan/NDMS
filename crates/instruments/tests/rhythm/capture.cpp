// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/devices/Register.h"
#include "nota/dsp/Device.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"
#include "nota/dsp/capabilities/IRhythmInstrument.h"
#include "nota/media/SampleBuffer.h"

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

int main(int argc, char** argv) {
    assert(argc == 2);
    nota::devices::registerBuiltinDevices();
    const std::string directory = argv[1];
    constexpr std::array pitches{36, 38, 39, 37, 42, 46, 45, 41};
    std::array<float, pitches.size() * 2 * 1024> samples{};
    for (size_t i = 0; i < pitches.size(); ++i) {
        const auto rhythm = nota::dsp::DeviceRegistry::createInstrument(12);
        rhythm->setSampleRate(48000);
        if (i == 0) {
            const auto state = rhythm->getState();
            write(directory + "/rhythm.bin", std::span<const uint8_t>(state));
        }
        float* note = samples.data() + i * 2048;
        rhythm->render(note, 17);
        rhythm->noteOn(pitches[i], 91.0f / 127.0f);
        rhythm->render(note + 34, 1007);
    }
    write(directory + "/rhythm.f32le", std::span<const float>(samples));

    const auto rhythm = nota::dsp::DeviceRegistry::createInstrument(12);
    rhythm->setSampleRate(48000);
    const auto pads = dynamic_cast<nota::dsp::capabilities::IRhythmInstrument*>(rhythm.get());
    assert(pads);
    auto sample = std::make_shared<nota::media::SampleBuffer>();
    sample->channels = 2;
    sample->sourceSampleRate = 48000;
    sample->frames = 256;
    sample->samples.resize(512);
    for (const int at : {39, 68, 100, 166, 201}) {
        sample->samples[at * 2] = 0.5f;
        sample->samples[at * 2 + 1] = -0.25f;
    }
    pads->setVoiceSample(0, sample);
    auto set = [&](const char* key, float value) {
        const auto index = rhythm->pluginParamIndexOfId(key);
        assert(index >= 0);
        rhythm->pluginParamSet(index, value);
    };
    set("v0_tune", 0.5f);
    set("v0_start", 0.125f);
    set("v0_length", 0.625f);
    set("v0_reverse", 1.0f);
    set("v0_pan", 0.25f);
    assert(pads->addVoiceDevice(0, 4) == 0); // Utility on pad 1 only.
    pads->voiceDevice(0, 0)->setParam(0, 0.63f);
    auto state = rhythm->getState();
    std::array<float, 1024> output{};
    rhythm->render(output.data(), 17);
    rhythm->noteOn(36, 91.0f / 127.0f);
    rhythm->render(output.data() + 34, 495);
    write(directory + "/sample.bin", std::span<const uint8_t>(state));
    write(directory + "/sample.f32le", std::span<const float>(output));
    write(directory + "/impulses.f32le", std::span<const float>(sample->samples));
}
