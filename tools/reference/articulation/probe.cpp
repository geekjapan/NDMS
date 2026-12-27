// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

#include "core/TempoMap.h"
#include "model/MidiClip.h"
#include "render/RenderHelpers.h"

#include <cmath>
#include <cstdio>
#include <memory>
#include <vector>

using namespace nota::detail;

namespace {

constexpr int sampleRate = 48000;
constexpr int samplesPerBeat = 24000;
constexpr int blockFrames = 512;
constexpr int endFrame = 144384;

struct Trace : nota::dsp::Instrument {
    int blockStart = 0;

    void setSampleRate(double) override {}
    void noteOn(int32_t pitch, float velocity) override {
        print(0x90, pitch, std::lround(velocity * 127.0f));
    }
    void noteOff(int32_t pitch) override { print(0x80, pitch, 0); }
    void allNotesOff() override {}
    void controller(int32_t cc, float value) override {
        print(0xb0, cc, std::lround(value * 127.0f));
    }
    void noteExpression(int32_t, int32_t, float) override {}
    void render(float*, int32_t) override {}
    bool takesTimedEvents() const override { return true; }
    bool takesArticulations() const override { return true; }

    void print(int status, int data1, int data2) const {
        const int channel = eventChannel == 0 ? 0 : eventChannel - 1;
        std::printf("%d %02x %d %d\n", blockStart + eventOffset, status | channel, data1, data2);
    }
};

bool capture(const char* name, MidiClip clip, const std::shared_ptr<const ArticulationTable>& table, double offsetMs) {
    std::puts(name);
    clip.articulations = buildArticulationTimeline(clip, table);
    const std::vector<MidiClip> clips{clip};
    const TempoMap tempo({{0, 120, 120, 0}});
    Trace trace;
    float output[blockFrames * 2]{};
    for (trace.blockStart = 0; trace.blockStart < endFrame; trace.blockStart += blockFrames) {
        ArticulationBlock block{blockFrames, static_cast<double>(trace.blockStart), samplesPerBeat, sampleRate, offsetMs};
        block.chase = trace.blockStart == 0;
        block.chaseStart = 0;
        block.tempoMap = &tempo;
        ArtEv events[kMaxBlockArt];
        int dropped = 0;
        const int count = scheduleArticulations(clips, *table, block, events, kMaxBlockArt, &dropped);
        if (dropped != 0) return false;
        playEvents(trace, output, blockFrames, nullptr, 0, nullptr, 0, events, count,
            static_cast<double>(trace.blockStart) / samplesPerBeat, samplesPerBeat, true, [] {});
    }
    return true;
}

} // namespace

int main() {
    using Kind = ArticulationActionKind;
    using Trigger = ArticulationTrigger;
    const ArticulationAction actions[] = {
        {Kind::Keyswitch, 0, 24, 1},
        {Kind::Keyswitch, 0, 35, 1},
        {Kind::ControlChange, 0, 58, 81},
        {Kind::ControlChange, 0, 58, 76},
        {Kind::Keyswitch, 2, 30, 127},
    };
    const ArticulationEntry entries[] = {
        {1, Trigger::Latching, 0, 0, 0, 3},
        {2, Trigger::Latching, -150, 30, 3, 1},
        {3, Trigger::Momentary, 0, 0, 4, 1},
    };
    const auto table = ArticulationTable::build(1, entries, 3, actions, 5);
    if (!table) return 1;

    MidiClip phrase;
    phrase.lengthBeats = 8;
    const int ids[] = {1, 1, 2, 3, 0};
    for (int beat = 0; beat < 5; ++beat) {
        Note note;
        note.startBeat = beat;
        note.articulation = ids[beat];
        phrase.notes.write().push_back(note);
    }

    if (!capture("original", phrase, table, 0) || !capture("shifted", phrase, table, -100)) return 1;
    phrase.notes.write()[1].articulation = 2;
    if (!capture("edited", phrase, table, 0)) return 1;

    MidiClip tie;
    tie.lengthBeats = 8;
    tie.notes.write() = {Note{60, 0, 0.01, 0.8f, 1}, Note{60, 0.04, 0.01, 0.8f, 3}};
    return capture("same-frame release", tie, table, 0) ? 0 : 1;
}
