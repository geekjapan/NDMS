// SPDX-License-Identifier: AGPL-3.0-only
// Plays the scripts on standard input through the pinned instruments (Nota ea4778c2) and prints
// the level of every 256 frames. The pedal follows RenderHelpers.h 48-93.

#include "instruments/bass/BassSynth.h"
#include "instruments/consort/Consort.h"
#include "instruments/flux/FluxSynth.h"
#include "instruments/keys/Keys.h"
#include "instruments/monolith/Monolith.h"
#include "instruments/operator/OperatorSynth.h"
#include "instruments/pendulum/PendulumSynth.h"
#include "instruments/pentad/Pentad.h"
#include "instruments/physical/PhysicalSynth.h"
#include "instruments/synth/Synth.h"
#include "instruments/twin/Twin.h"
#include "instruments/volt/VoltSynth.h"
#include "instruments/wavetable/WavetableSynth.h"
#include "nota/dsp/rt/MidiControllerTypes.h"

#include <cmath>
#include <cstdio>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

using namespace nota;

static std::unique_ptr<nota::dsp::Instrument> create(const std::string& name) {
    if (name == "bass") return std::make_unique<BassSynth>();
    if (name == "consort") return std::make_unique<Consort>();
    if (name == "flux") return std::make_unique<FluxSynth>();
    if (name == "keys") return std::make_unique<Keys>();
    if (name == "monolith") return std::make_unique<Monolith>();
    if (name == "operator") return std::make_unique<OperatorSynth>();
    if (name == "pendulum") return std::make_unique<PendulumSynth>();
    if (name == "pentad") return std::make_unique<Pentad>();
    if (name == "physical") return std::make_unique<PhysicalSynth>();
    if (name == "synth") return std::make_unique<Synth>();
    if (name == "twin") return std::make_unique<Twin>();
    if (name == "volt") return std::make_unique<VoltSynth>();
    if (name == "wavetable") return std::make_unique<WavetableSynth>();
    std::fprintf(stderr, "unknown instrument %s\n", name.c_str());
    std::exit(1);
}

struct Player {
    std::unique_ptr<nota::dsp::Instrument> device;
    bool pedal = false, pending[128]{};
    float release[128]{};
    std::vector<float> output;

    void sendOff(int pitch, float velocity) {
        if (velocity > 0.0f) device->noteOffVelocity(pitch, velocity);
        else
            device->noteOff(pitch);
    }
    void sendPending(int pitch) {
        if (!pending[pitch]) return;
        pending[pitch] = false;
        sendOff(pitch, release[pitch]);
    }
    void on(int pitch, float velocity) {
        sendPending(pitch);
        device->noteOn(pitch, velocity);
    }
    void off(int pitch, float velocity) {
        if (pedal && !device->handlesSustain()) {
            pending[pitch] = true;
            release[pitch] = velocity;
        } else {
            sendOff(pitch, velocity);
        }
    }
    void controller(int index, float value) {
        if (index == nota::dsp::kCtlSustain && !device->handlesSustain()) {
            pedal = value >= 0.5f;
            if (!pedal)
                for (int pitch = 0; pitch < 128; ++pitch) sendPending(pitch);
        }
        device->controller(index, value);
    }
    void render(int frames) {
        for (int done = 0; done < frames;) {
            const int count = std::min(frames - done, 256);
            std::vector<float> block(2 * count);
            device->render(block.data(), count);
            output.insert(output.end(), block.begin(), block.end());
            done += count;
        }
    }
};

int main() {
    std::unique_ptr<Player> player;
    std::string line;
    while (std::getline(std::cin, line)) {
        std::istringstream words(line);
        std::string verb;
        if (!(words >> verb)) continue;
        if (verb == "play") {
            std::string name;
            words >> name;
            player = std::make_unique<Player>();
            player->device = create(name);
            player->device->setSampleRate(48000.0);
        } else if (verb == "set") {
            std::string id;
            float value;
            words >> id >> value;
            const int index = player->device->pluginParamIndexOfId(id);
            if (index < 0) {
                std::fprintf(stderr, "unknown parameter %s\n", id.c_str());
                return 1;
            }
            player->device->pluginParamSet(index, value);
        } else if (verb == "on" || verb == "off") {
            int pitch, velocity;
            words >> pitch >> velocity;
            const float level = static_cast<float>(velocity) / 127.0f;
            verb == "on" ? player->on(pitch, level) : player->off(pitch, level);
        } else if (verb == "cc") {
            int index;
            float value;
            words >> index >> value;
            player->controller(index, value);
        } else if (verb == "express") {
            int pitch, dimension;
            float value;
            words >> pitch >> dimension >> value;
            player->device->noteExpression(pitch, dimension, value);
        } else if (verb == "wait") {
            int frames;
            words >> frames;
            player->render(frames);
        } else if (verb == "end") {
            const auto& output = player->output;
            for (size_t at = 0; at < output.size(); at += 512) {
                double sum = 0.0;
                for (size_t i = at; i < std::min(at + 512, output.size()); ++i) sum += double(output[i]) * output[i];
                std::printf(at ? " %.6g" : "%.6g", std::sqrt(sum / 512.0));
            }
            std::printf("\n");
        }
    }
}
