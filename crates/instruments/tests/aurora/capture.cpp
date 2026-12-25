// SPDX-License-Identifier: AGPL-3.0-only
// Synthetic single-note captures from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Build and run against Nota's release libraries independently of the Rust crate.

#include "nota/devices/Register.h"
#include "nota/dsp/DeviceRegistry.h"
#include "nota/dsp/Instrument.h"
#include "nota/dsp/capabilities/IWavetableInstrument.h"

#include <array>
#include <cassert>
#include <cmath>
#include <fstream>
#include <memory>
#include <numbers>
#include <span>
#include <string>

namespace {

template <typename T>
void write(const std::string& path, std::span<const T> data) {
    std::ofstream file(path, std::ios::binary);
    file.write(reinterpret_cast<const char*>(data.data()), data.size_bytes());
    assert(file);
}

void patch_aurora(nota::dsp::Instrument& device) {
    const auto set = [&](const std::string& id, float value) {
        const int index = device.pluginParamIndexOfId(id);
        assert(index >= 0);
        device.pluginParamSet(index, value);
    };
    using nota::dsp::WavetableAsset;
    using nota::dsp::capabilities::IWavetableInstrument;
    std::array<float, WavetableAsset::kSize * 2> samples{};
    for (int i = 0; i < WavetableAsset::kSize; ++i) {
        const double phase = 2.0 * std::numbers::pi * i / WavetableAsset::kSize;
        samples[i] = static_cast<float>(0.6 * std::sin(phase) + 0.2 * std::sin(13.0 * phase));
        samples[WavetableAsset::kSize + i] = static_cast<float>(0.6 * std::sin(2.0 * phase));
    }
    std::shared_ptr<const WavetableAsset> asset;
    assert(WavetableAsset::buildFromFrames(samples.data(), 2, "Synthetic", 0, asset) == WavetableAsset::Ok);
    auto* table = dynamic_cast<IWavetableInstrument*>(&device);
    assert(table != nullptr);
    table->setWavetable(0, asset);
    table->setWavetable(1, asset);
    set("position", 0.7f);
    set("osc1warpmode", 0.5f);
    set("osc2on", 1.0f);
    set("osc2position", 0.2f);
    set("osc2warpmode", 1.0f);
    set("osc2level", 0.6f);
    set("routeosc2", 0.35f);
    set("fil2type", 0.5f);
    set("fil1slope", 1.0f);
    set("fil1env", 0.7f);
    set("sublevel", 0.33f);
    set("dcurve", 0.2f);
    set("rcurve", 0.7f);
    set("envexp", 1.0f);
    set("mac1val", 0.6f);
    set("mac1dest", 1.0f / 11.0f);
    set("mac1amt", 0.72f);
    set("mtx3_2", 0.61f);
    set("mtx2_4", 0.83f);
    set("lfo2sync", 3.0f / 7.0f);
    set("fxdrive", 0.33f);
    set("fxdrivemode", 0.5f);
    set("fxtone", 0.9f);
    set("fxchorus", 0.64f);
    set("fxchorusvoices", 1.0f);
    set("fxreverb", 0.6f);
}

void capture(const std::string& file, int kind, bool custom = false) {
    auto device = nota::dsp::DeviceRegistry::createInstrument(kind);
    assert(device && device->kind() == kind);
    device->setSampleRate(48000.0);
    device->setSleepMode(nota::dsp::PluginSleepMode::Never);
    if (custom) patch_aurora(*device);
    const auto state = device->getState();
    write(file + ".bin", std::span<const uint8_t>(state));
    if (custom) {
        auto* table = dynamic_cast<nota::dsp::capabilities::IWavetableInstrument*>(device.get());
        assert(table != nullptr);
        const auto without_tables = table->serializeState(false);
        write(file + "-external.bin", std::span<const uint8_t>(without_tables));
    }

    constexpr int size = 4096;
    std::array<float, 2 * size> output{};
    device->setTransport(1.5, 24000.0, true);
    device->render(output.data(), 17);
    device->noteOn(57, 91.0f / 127.0f);
    if (custom) device->noteExpression(57, 1, 0.75f);
    device->render(output.data() + 2 * 17, 1301);
    device->noteOff(57);
    device->render(output.data() + 2 * 1318, size - 1318);
    write(file + ".f32le", std::span<const float>(output));
}

}

int main(int argc, char** argv) {
    assert(argc == 3);
    nota::devices::registerBuiltinDevices();
    capture(std::string(argv[1]) + "/factory", 5);
    capture(std::string(argv[1]) + "/custom", 5, true);
    capture(std::string(argv[2]) + "/factory", 11);
}
