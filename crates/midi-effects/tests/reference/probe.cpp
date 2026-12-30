// SPDX-License-Identifier: AGPL-3.0-only
// Build with Clang C++20 and -ffp-contract=off against the pinned Nota commit ea4778c2.
// Include every modules/*/include directory and modules/devices/src. Link
// modules/dsp/src/MidiDevice.cpp and modules/devices/src/midi_fx/*/*.cpp.
// Its stdout is the event fixture in response.txt.

#include "midi_fx/velocity/MidiVelocity.h"
#include "midi_fx/arpeggiator/Arpeggiator.h"
#include "midi_fx/chord/MidiChord.h"
#include "midi_fx/scale/MidiScale.h"
#include "midi_fx/note_length/MidiNoteLength.h"
#include "midi_fx/random/MidiRandom.h"
#include <iostream>
#include <vector>
using namespace nota;
using nota::dsp::MidiEv;
std::vector<MidiEv> run(dsp::MidiDevice& fx, const std::vector<MidiEv>& in, int frames, int absolute=0, int limit=1024) {
  fx.setSampleRate(48000, frames);
  MidiEv out[1024]; int n=0;
  fx.process(in.data(), in.size(), out, n, limit, frames, absolute / 24000.0, 24000.0, true);
  return {out, out+n};
}
void notes(const char* label, const std::vector<MidiEv>& list, int at=0) {
  std::cout << label;
  for (const auto& n : list) std::cout << ' ' << (n.off + at) << ',' << n.on << ',' << n.pitch << ',' << std::lround(n.vel * 127.0f) << ',' << n.route.noteId;
  std::cout << '\n';
}
int main() {
  for (int mode=0; mode<3; ++mode) for (int dir=0; dir<3; ++dir) {
    MidiVelocity fx;
    fx.setParam(0, 0.42f);
    fx.setParam(2, 0.95f);
    fx.setParam(5, 0.05f);
    fx.setParam(4, mode);
    fx.setParam(6, dir);
    fx.setParam(7, 1);
    fx.setParam(1, 0.75f);
    fx.setParam(3, 0.8f);
    std::vector<MidiEv> in;
    for (int v=1; v<=127; ++v) in.emplace_back(v, true, 60, v/127.0f, 0.0f, dsp::NoteRoute{0, 1});
    auto out = run(fx, in, 128);
    std::cout << "velocity-" << mode << '-' << dir;
    for (const auto& n : out) std::cout << ' ' << std::lround(n.vel * 127.f);
    std::cout << '\n';
    run(fx, in, 128, 128, 2);
    auto next = run(fx, {{0,true,60,64/127.f,0,{0,1}}}, 128, 256);
    std::cout << "overflow-" << mode << '-' << dir << ' ' << std::lround(next[0].vel*127.f) << '\n';
  }
  {
    MidiVelocity fx;
    fx.setParam(0, 0.5f);
    fx.setParam(2, 70.0f / 127.0f);
    fx.setParam(3, 5.0f / 64.0f);
    fx.setParam(4, 1.0f);
    fx.setParam(5, 115.0f / 127.0f);
    fx.setParam(7, 1.0f);
    std::vector<MidiEv> in;
    for (int v=1; v<=127; ++v) in.emplace_back(v, true, 60, v/127.0f, 0.0f, dsp::NoteRoute{0, 1});
    std::cout << "tight-groove";
    for (const auto& n : run(fx, in, 128)) std::cout << ' ' << std::lround(n.vel * 127.f);
    std::cout << '\n';
  }
  {
    MidiRandom fx;
    fx.setParam(0, 1);
    fx.setParam(1, 12);
    fx.setParam(2, 0.75f);
    fx.setParam(3, 0.4f);
    fx.setParam(5, 0.5f);
    fx.setParam(6, 2);
    fx.setParam(9, 1);
    fx.setParam(10, 41);
    std::vector<MidiEv> in;
    for (int i=0; i<6; ++i) {
      in.emplace_back(1000*i, true, 60, 80/127.f, 0, dsp::NoteRoute{0, static_cast<uint32_t>(i+1)});
      in.emplace_back(1000*i+333, false, 60, 0, 0, dsp::NoteRoute{0, static_cast<uint32_t>(i+1)});
    }
    notes("random",run(fx,in,8192));
    fx.reset();
    notes("random-reset",run(fx,in,8192));
  }
  {
    MidiNoteLength fx;
    fx.setParam(2, 2);
    fx.setParam(4, 25);
    notes("length-note",run(fx,{{11,true,60,99/127.f,0.5f,{0,12}}},4096));
    notes("length-off",run(fx,{{900,false,60,0,0,{0,12}}},4096,4096),4096);
  }
  {
    MidiChord chord;
    MidiScale scale;
    chord.setParam(6,0);
    const std::vector<MidiEv> in{{5,true,61,100/127.f,0.0f,{0,42}},{26,false,61,0,0,{0,42}}};
    notes("chord-scale", run(scale,run(chord,in,128),128));
    chord.reset(); scale.reset();
    notes("scale-chord", run(chord,run(scale,in,128),128));
  }
  {
    Arpeggiator fx;
    fx.setParam(9, 2);
    notes("arp-start",run(fx,{{10,true,60,100/127.f,0,{0,7}}},4096));
    notes("arp-seek",run(fx,{},4096,9000),9000);
    notes("arp-seek-2",run(fx,{},4096,15000),15000);
  }
  {
    // The values that Learn and Follow Key leave in the device, after each note.
    MidiScale fx;
    uint32_t id = 0;
    auto play = [&](const char* label, int pitch) {
      run(fx,{{0,true,pitch,100/127.f,0,{0,++id}},{64,false,pitch,0,0,{0,id}}},128);
      std::cout << label;
      for (int i=0; i<15; ++i) std::cout << ' ' << fx.getParam(i);
      std::cout << '\n';
    };
    fx.setParam(0, 2);
    fx.setParam(19, 1);
    play("scale-learn-1", 62);
    play("scale-learn-2", 66);
    fx.setParam(15, 2);
    play("scale-learn-fold", 69);
    fx.setParam(1, 0);
    play("scale-learn-type", 61);
    fx.reset();
    play("scale-learn-reset", 64);
    fx.setParam(19, 0);
    play("scale-learn-off", 65);
    fx.setParam(19, 1);
    play("scale-learn-again", 74);
    MidiScale followed;
    followed.setParam(1, 0);
    followed.setParam(16, 1);
    std::cout << "scale-follow";
    for (int pitch : {67, 71, 74, 66, 67, 62, 69, 73, 76, 66, 69, 62, 61}) {
      run(followed,{{0,true,pitch,100/127.f,0,{0,1}},{64,false,pitch,0,0,{0,1}}},128);
      std::cout << ' ' << followed.getParam(0);
    }
    std::cout << '\n';
  }
}
