// SPDX-License-Identifier: AGPL-3.0-only

#include "instruments/grain/GrainSynth.h"
#include "instruments/mosaic/Mosaic.h"
#include <chrono>
#include <fstream>
#include <iostream>
#include <thread>
#include <cmath>

void capture(nota::dsp::Instrument& device, const char* output, int note, int release=4096) {
    const int frames = 8192;
    float audio[2 * frames] = {};
    device.noteOn(note, 100.f / 127.f);
    for (int i=0; i<frames; i+=128) {
        if (i==release) device.noteOff(note);
        device.render(audio+i*2, 128);
    }
    std::ofstream file(output, std::ios::binary);
    file.write(reinterpret_cast<const char*>(audio), sizeof(audio));
}

int main() {
    nota::GrainSynth grain;
    grain.setSampleRate(48000);
    std::ofstream state("grain-v0.bin", std::ios::binary);
    const auto bytes = grain.getState();
    state.write(reinterpret_cast<const char*>(bytes.data()), bytes.size() - 4);
    capture(grain, "grain-native.f32le", 60);
    nota::GrainSynth grain_dry;
    grain_dry.setSampleRate(48000);
    auto sample = std::make_shared<nota::SampleBuffer>();
    sample->sourceSampleRate=32000;
    sample->channels=2;
    sample->frames=2048;
    sample->samples.resize(4096);
    for(int frame=0;frame<2048;++frame) {
        sample->samples[frame*2]=float((frame%13)-6)/32.0f;
        sample->samples[frame*2+1]=float((frame%17)-8)/32.0f;
    }
    grain_dry.setSample(sample, 50, false);
    grain_dry.pluginParamSet(2, 0.0);
    grain_dry.pluginParamSet(3, 0.0);
    grain_dry.pluginParamSet(11, 0.0);
    grain_dry.pluginParamSet(1, 0.8);
    grain_dry.pluginParamSet(21, 2.0/3.0);
    grain_dry.pluginParamSet(22, 0.45);
    capture(grain_dry, "grain-dry-native.f32le", 55);
    nota::Mosaic mosaic;
    mosaic.setSampleRate(48000);
    mosaic.setProgram("mosaic 1\nfile oracle.wav\ngroup gain=-2 tune=10\nzone f=0 root=60 klo=60 khi=64 s=8 e=1024 lm=1 ls=200 le=700 xf=0.001\nzone f=0 root=60 klo=60 khi=60 s=400 e=850 trig=1\n");
    while(mosaic.status().state==1) std::this_thread::sleep_for(std::chrono::milliseconds(2));
    if(mosaic.status().missing) return 2;
    const auto mosaic_bytes=mosaic.getState();
    std::ofstream m("mosaic-v1.bin", std::ios::binary);
    m.write(reinterpret_cast<const char*>(mosaic_bytes.data()), mosaic_bytes.size());
    capture(mosaic, "mosaic-native.f32le", 60);
    nota::Mosaic sf;
    sf.setSampleRate(48000);
    sf.setProgram("mosaic 1\nfile oracle.sf2 sf2=0 pre=2 post=3\nzone f=0 root=60 klo=60 khi=60 s=2 e=1024 lm=2 ls=200 le=700\n");
    while(sf.status().state==1) std::this_thread::sleep_for(std::chrono::milliseconds(2));
    if(sf.status().missing) return 3;
    capture(sf, "mosaic-sf2-native.f32le", 60);
}
