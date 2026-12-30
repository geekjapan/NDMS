// SPDX-License-Identifier: AGPL-3.0-only
// See reference.md. Renders loop crossfades, a program that is replaced under sounding voices
// and a lowered voice limit.

#include "instruments/mosaic/Mosaic.h"
#include "nota/media/AudioFile.h"
#include "nota/media/SampleBuffer.h"
#include <chrono>
#include <fstream>
#include <map>
#include <string>
#include <thread>
#include <vector>

constexpr int kBlock = 128, kFrames = 8192;
using Step = void (*)(nota::Mosaic&);
using Steps = std::map<int, Step>;

// The PCM that the Rust test writes to these two files. The loader only needs them to exist.
std::shared_ptr<nota::SampleBuffer> nota::media::decodeAudioFile(const std::string& path) {
    const bool other = path.find("other") != std::string::npos;
    auto sample = std::make_shared<nota::SampleBuffer>();
    sample->sourceSampleRate = 32000;
    sample->channels = 2;
    sample->frames = 2048;
    for (int i = 0; i < 2048; ++i) {
        sample->samples.push_back(other ? (i % 11 - 5) / 32.f : (i % 13 - 6) / 32.f);
        sample->samples.push_back(other ? (i % 19 - 9) / 32.f : (i % 17 - 8) / 32.f);
    }
    return sample;
}

void load(nota::Mosaic& device, const std::string& program) {
    device.setProgram("mosaic 1\n" + program);
    while (device.status().state == 1) std::this_thread::sleep_for(std::chrono::milliseconds(1));
    if (device.status().missing) std::exit(2);
}

void capture(const std::string& name, const std::string& program, const Steps& steps) {
    nota::Mosaic device;
    device.setSampleRate(48000);
    load(device, program);
    std::vector<float> audio(2 * kFrames);
    for (int block = 0; block * kBlock < kFrames; ++block) {
        if (const auto step = steps.find(block); step != steps.end()) step->second(device);
        device.render(audio.data() + 2 * kBlock * block, kBlock);
    }
    std::ofstream file(name + "-checkpoints.f32le", std::ios::binary);
    for (int frame = 0; frame < kFrames; frame += 37)
        file.write(reinterpret_cast<const char*>(&audio[2 * frame]), 8);
}

int main() {
    const float velocity = 100.f / 127.f;
    static float v = velocity;
    // A fade inside the loop, and one that half of the loop limits.
    for (const auto& [name, zone] : {std::pair<std::string, std::string>{"crossfade", "ls=200 le=1800 xf=0.02"},
             {"crossfade-limited", "ls=1000 le=1400 xf=0.5"}})
        capture(name, "file oracle.wav\nzone f=0 root=60 lm=1 " + zone + "\n",
            {{0, [](nota::Mosaic& m) { m.noteOn(64, v); }}, {48, [](nota::Mosaic& m) { m.noteOff(64); }}});
    // Another preset, a note on it, its zones edited, and back.
    capture("swap", "file oracle.wav\nzone f=0 root=60 lm=1 ls=200 le=1800\n",
        {{0, [](nota::Mosaic& m) { m.noteOn(60, v); }},
            {10, [](nota::Mosaic& m) { load(m, "file other.wav\nzone f=0 root=60 lm=1 xf=0.01\nzone f=0 root=67 lm=2 pan=0.5\n"); }},
            {12, [](nota::Mosaic& m) { m.noteOn(67, v); }},
            {20, [](nota::Mosaic& m) { load(m, "file other.wav\nzone f=0 root=60 gain=-12\n"); }},
            {30, [](nota::Mosaic& m) { m.noteOff(60); }},
            {36, [](nota::Mosaic& m) { load(m, "file oracle.wav\nzone f=0 root=60 lm=1 ls=200 le=1800\n"); }},
            {38, [](nota::Mosaic& m) { m.noteOn(62, v); }},
            {50, [](nota::Mosaic& m) { m.noteOff(67); }}});
    // Forty notes, then a limit of sixteen.
    capture("limit", "file oracle.wav\nzone f=0 root=60 lm=1\n",
        {{0, [](nota::Mosaic& m) {
             m.pluginParamSet(nota::Mosaic::Polyphony, 1.0f);
             m.pluginParamSet(nota::Mosaic::OldFade, 0.5f);
             for (int pitch = 40; pitch < 80; ++pitch) m.noteOn(pitch, v);
         }},
            {8, [](nota::Mosaic& m) { m.pluginParamSet(nota::Mosaic::Polyphony, 0.0f); }},
            {16, [](nota::Mosaic& m) { m.noteOn(80, v); }}});
}
