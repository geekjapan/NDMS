// SPDX-License-Identifier: AGPL-3.0-only
// Test driver for separately built, pinned Nota devices.

#include <nota/devices/Register.h>
#include <nota/dsp/Device.h>
#include <nota/dsp/DeviceRegistry.h>
#include <array>
#include <cmath>
#include <iostream>
#include <iomanip>
#include <utility>
#include <vector>

int main() {
  std::cout << std::setprecision(9);
  nota::devices::registerBuiltinDevices();
  using P = std::pair<int,float>;
  const std::vector<std::pair<int,std::vector<P>>> cases {
    {0,{}}, {1,{{0,-60},{2,0.1}}}, {2,{}}, {3,{}}, {4,{}}, {6,{}}, {7,{{0,0.37}}}, {8,{}},
    {9,{{1,1},{2,0.75},{4,0.5}}}, {10,{}}, {11,{}}, {12,{}},
    {13,{{1,2},{2,440},{5,1},{6,-55},{7,-20}}}, {14,{{0,-12}}}, {15,{}}, {16,{{10,1}}},
    {17,{}}, {18,{}}, {19,{{0,1},{5,0}}}, {20,{}}, {21,{{26,0.1},{27,0.7}}},
    {22,{{37,1},{38,0}}}, {23,{}}, {24,{}}, {25,{}}, {26,{}}, {27,{}}, {29,{}}
  };
  for (const auto& [kind, params] : cases) {
    auto device = nota::dsp::DeviceRegistry::createAudioEffect(kind);
    if (!device) return 1;
    device->setSampleRate(48000, 256);
    for (auto [parameter,value] : params) device->setParam(parameter,value);
    std::array<float,512> audio;
    for (int b=0;b<50;++b) {
      double beat = b * 256.0 / 24000;
      nota::dsp::TransportInfo info;
      info.bpm = 120;
      info.ppqPosition = beat;
      info.tsNum = info.tsDenom = 4;
      info.isPlaying = true;
      device->setTransportInfo(info);
      device->setTransport(beat, 24000, true);
      for (int i=0;i<256;++i) audio[2*i] = audio[2*i+1] = std::sin((b*256+i)*6.283185307179586f*440/48000)*(kind==19 ? 0.05f : 0.9f);
      device->process(audio.data(), 256);
    }
    std::array<float,8192> scope;
    const int count = device->scopeRead(scope.data(), scope.size());
    std::cout << kind << ' ' << device->gainReductionDb() << ' ' << count;
    if (kind == 0 || kind == 4 || kind == 6 || kind == 8 || kind == 12 || kind == 13 ||
        kind == 14 || kind == 16 || kind == 17 || kind == 27 || kind == 29) {
      const int header = kind == 4 ? 48 : kind == 14 ? 40 : kind == 29 ? 11 :
          kind == 27 ? 2 : kind == 0 || kind == 16 ? 16 : 32;
      for (int i = 0; i < header; ++i) std::cout << ' ' << scope[i];
      if (kind == 16) {
        for (int i : {15,50,114,115,116,200}) std::cout << ' ' << scope[16+i];
      }
    }
    if (kind == 22) {
      const int sync = device->layerWave(6, scope.data(), scope.size());
      std::cout << ' ' << sync;
      for (int i = 0; i < 8; ++i) std::cout << ' ' << scope[i];
    }
    std::cout << '\n';
    if (kind == 4 || kind == 6 || kind == 8 || kind == 12 || kind == 14 || kind == 16 || kind == 17) {
      std::cout << "text " << kind << ' ' << device->deviceText(0) << '\n';
    }
  }
}
