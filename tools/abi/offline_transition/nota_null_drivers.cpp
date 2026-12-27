// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#include "nota/nota_engine.h"
#include "nota/io/audio/AudioDriverRegistry.h"
#include "nota/io/audio/NullAudioDriver.h"
#include "nota/io/midi/MidiDriverRegistry.h"
#include "nota/io/midi/NullMidiDriver.h"

namespace audio = nota::io::audio;
namespace midi = nota::io::midi;

class SyntheticAudio final : public audio::IAudioDriver {
    audio::NullAudioDriver driver;
public:
    std::string_view id() const noexcept override { return "coreaudio"; }
    std::string_view displayName() const noexcept override { return driver.displayName(); }
    audio::DriverCapabilities capabilities() const noexcept override { return driver.capabilities(); }
    std::vector<audio::AudioDeviceInfo> enumerateDevices(bool input) const override { return driver.enumerateDevices(input); }
    uint32_t resolveDeviceId(std::string_view uid, bool input) const override { return driver.resolveDeviceId(uid, input); }
    std::string effectiveDeviceUid(std::string_view uid, bool input) const override { return driver.effectiveDeviceUid(uid, input); }
    std::unique_ptr<audio::IAudioOutputStream> createOutputStream() const override { return driver.createOutputStream(); }
    std::unique_ptr<audio::IAudioInputStream> createInputStream() const override { return driver.createInputStream(); }
};

class SyntheticMidi final : public midi::IMidiDriver {
    midi::NullMidiDriver driver;
public:
    std::string_view id() const noexcept override { return "coremidi"; }
    std::string_view displayName() const noexcept override { return driver.displayName(); }
    std::vector<midi::MidiDeviceInfo> enumerateInputs() const override { return driver.enumerateInputs(); }
    std::string endpointUid(uint32_t n) const override { return driver.endpointUid(n); }
    std::string endpointName(uint32_t n) const override { return driver.endpointName(n); }
    uint32_t portsGeneration() const override { return driver.portsGeneration(); }
    std::unique_ptr<midi::IMidiInput> createInput() const override { return driver.createInput(); }
    std::unique_ptr<midi::IMidiOutput> createOutput() const override { return driver.createOutput(); }
};

extern "C" int install_null_drivers(decltype(&nota_engine_start) engineStart) {
    if (engineStart != &nota_engine_start) return 0;
    audio::registerBuiltinAudioDrivers();
    midi::registerBuiltinMidiDrivers();
    if (audio::systemDriverId(audio::AudioSystem::Native) != "coreaudio" ||
        midi::MidiDriverRegistry::instance().defaultDriver()->id() != "coremidi") return 0;
    auto syntheticAudio = std::make_shared<SyntheticAudio>();
    auto syntheticMidi = std::make_shared<SyntheticMidi>();
    audio::AudioDriverRegistry::instance().registerDriver(syntheticAudio);
    midi::MidiDriverRegistry::instance().registerDriver(syntheticMidi);
    return audio::AudioDriverRegistry::instance().find("coreaudio") == syntheticAudio &&
           midi::MidiDriverRegistry::instance().defaultDriver() == syntheticMidi;
}
