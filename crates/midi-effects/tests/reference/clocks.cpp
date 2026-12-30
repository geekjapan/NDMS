// SPDX-License-Identifier: AGPL-3.0-only
// Build like probe.cpp. Run with clocks-input.txt as the argument; its stdout is clocks.txt.
// Every device plays the same clip notes at each clock. An event is frame,on,pitch,velocity,
// and events that share a frame are listed by that tuple.
//
// The chord runs one frame at a time. Its strum does not depend on the block length, except
// that MidiChord.cpp:127 sends every edge of the block before it reads the key-ups. A key
// that comes up earlier in the same block is then released first, and that onset is never
// released (RenderHelpers.h:41 also puts the release first).

#include "midi_fx/arpeggiator/Arpeggiator.h"
#include "midi_fx/chord/MidiChord.h"
#include "midi_fx/note_length/MidiNoteLength.h"
#include <algorithm>
#include <cmath>
#include <fstream>
#include <iostream>
#include <memory>
#include <sstream>
#include <tuple>
#include <vector>
using namespace nota;
struct Setting { std::string label; int kind; std::vector<std::pair<int, float>> values; };
struct Clock { double rate, bpm; int block; };
struct Clip { double beat; int pitch, velocity; double length; };
struct Edge { long frame; bool on; int pitch, velocity; float length; };
int main(int, char** argv) {
  std::vector<Setting> settings; std::vector<Clock> clocks; std::vector<Clip> clips;
  std::ifstream input(argv[1]);
  for (std::string line; std::getline(input, line);) {
    std::istringstream in(line); std::string word; in >> word;
    if (word == "device") {
      Setting s; in >> s.label >> s.kind;
      while (in >> word) { const auto at = word.find('='); s.values.emplace_back(std::stoi(word.substr(0, at)), std::stof(word.substr(at + 1))); }
      settings.push_back(s);
    } else if (word == "clock") { Clock c; in >> c.rate >> c.bpm >> c.block; clocks.push_back(c); }
    else { Clip c; in >> c.beat >> c.pitch >> c.velocity >> c.length; clips.push_back(c); }
  }
  for (const auto& clock : clocks) {
    const double spb = clock.rate * 60.0 / clock.bpm;
    std::vector<Edge> edges;
    for (const auto& c : clips) {
      const long on = std::lround(c.beat * spb);
      edges.push_back({on, true, c.pitch, c.velocity, static_cast<float>(c.length)});
      edges.push_back({on + std::max(1L, std::lround(c.length * spb)), false, c.pitch, 0, 0.0f});
    }
    std::stable_sort(edges.begin(), edges.end(), [](const Edge& a, const Edge& b) { return std::tie(a.frame, a.on) < std::tie(b.frame, b.on); });
    for (const auto& s : settings) {
      std::unique_ptr<MidiDevice> fx;
      if (s.kind == 0) fx.reset(new Arpeggiator); else if (s.kind == 1) fx.reset(new MidiChord); else fx.reset(new MidiNoteLength);
      const int block = s.kind == 1 ? 1 : clock.block;
      fx->setSampleRate(clock.rate, block);
      for (const auto& [index, value] : s.values) fx->setParam(index, value);
      std::vector<std::tuple<long, int, int, int>> played;
      size_t next = 0;
      for (long start = 0; start < std::lround(17.0 * spb); start += block) {
        std::vector<MidiEv> in;
        for (; next < edges.size() && edges[next].frame < start + block; ++next) {
          const auto& e = edges[next];
          in.push_back({static_cast<int>(e.frame - start), e.on, e.pitch, e.velocity / 127.0f, e.length});
        }
        MidiEv out[1024]; int n = 0;
        fx->process(in.data(), static_cast<int>(in.size()), out, n, 1024, block, start / spb, spb, true);
        for (int i = 0; i < n; ++i) played.emplace_back(start + out[i].off, out[i].on, out[i].pitch, out[i].on ? std::lround(out[i].vel * 127.0f) : 0);
      }
      std::sort(played.begin(), played.end());
      std::cout << s.label << '-' << clock.rate << '-' << clock.bpm << '-' << clock.block;
      for (const auto& [frame, on, pitch, velocity] : played) std::cout << ' ' << frame << ',' << on << ',' << pitch << ',' << velocity;
      std::cout << '\n';
    }
  }
}
