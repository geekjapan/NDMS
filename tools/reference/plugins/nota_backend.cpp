// SPDX-License-Identifier: AGPL-3.0-only

#include "nota/pluginhost/PluginHostBackendRegistry.h"

#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string_view>

namespace {

constexpr int rate = 48000;
constexpr int frames = 64;
constexpr int channels = 2;

int fail(const char* error) {
    std::fprintf(stderr, "%s\n", error);
    return 1;
}

} // namespace

int main(int argc, const char* argv[]) {
    if (argc != 3 || argv[2][0] != '/') return fail("usage: nota_backend VST2|VST3 /absolute/fixture");
    const std::string_view format = argv[1];
    if (format != "VST2" && format != "VST3") return fail("unknown fixture format");

    std::array<std::array<float, channels>, frames> input;
    if (std::fread(input.data(), sizeof(input[0]), frames, stdin) != frames || std::fgetc(stdin) != EOF)
        return fail("expected one interleaved stereo f32 block");

    nota::pluginhost::registerBuiltinHostBackends();
    auto backend = nota::pluginhost::PluginHostBackendRegistry::instance().find(format);
    if (!backend) return fail("Nota backend unavailable");
    nota::dsp::PluginDescriptor desc;
    desc.formatName = format;
    desc.fileOrIdentifier = argv[2];
    if (format == "VST3") {
        desc.name = "NDMS VST3 Gain";
        // JUCE selects VST3 classes by the 31-fold hash of the four FUID words.
        std::uint32_t hash = 0;
        for (auto word : {0x4e444d53u, 0x54455354u, 0x4741494eu, 0x56335431u})
            hash = 31u * hash + word;
        desc.uniqueId = static_cast<std::int32_t>(hash);
    }
    std::string error;
    auto plugin = backend->createInstance(desc, rate, frames, &error);
    if (!plugin) return fail(error.c_str());
    plugin->setNonRealtime(true, false);
    if (plugin->hasEditor() || plugin->formatId() != format || !plugin->configureBuses(false) ||
        !plugin->prepare(rate, frames) || !plugin->isNonRealtime() ||
        plugin->mainInputChannelCount() != channels || plugin->mainOutputChannelCount() != channels ||
        plugin->paramCount() != 1 || plugin->paramGet(0) != 0.5f)
        return fail("unexpected Nota fixture configuration");

    auto id = static_cast<std::uint32_t>(plugin->descriptor().uniqueId);
    if (format == "VST2") {
        // No UID was supplied to the backend. The NV2S v1 header stores the UID read from AEffect.
        const auto state = plugin->getState();
        if (state.size() < 24 || std::memcmp(state.data(), "NV2S\x01\x00\x00\x00", 8) != 0)
            return fail("unexpected Nota VST2 state header");
        id = static_cast<std::uint32_t>(state[12]) | (static_cast<std::uint32_t>(state[13]) << 8) |
             (static_cast<std::uint32_t>(state[14]) << 16) | (static_cast<std::uint32_t>(state[15]) << 24);
    }

    std::array<decltype(input), 2> output;
    for (std::size_t block = 0; block < output.size(); ++block) {
        if (block == 1) plugin->paramSet(0, 0.25f);
        std::array<std::array<float, frames>, channels> planar;
        for (int i = 0; i < frames; ++i)
            for (int c = 0; c < channels; ++c) planar[c][i] = input[i][c];
        float* ptrs[] = {planar[0].data(), planar[1].data()};
        plugin->process(ptrs, channels, frames, nullptr, 0, nullptr);
        for (int i = 0; i < frames; ++i)
            for (int c = 0; c < channels; ++c) output[block][i][c] = planar[c][i];
    }
    const auto latency = plugin->latencySamples();
    plugin->release();
    plugin.reset();
    std::printf("%08x %d\n", id, latency);
    if (std::fwrite(output.data(), sizeof(input), output.size(), stdout) != output.size() ||
        std::fflush(stdout) != 0)
        return fail("writing Nota PCM failed");
}
