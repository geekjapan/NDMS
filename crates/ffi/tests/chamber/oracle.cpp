// SPDX-License-Identifier: AGPL-3.0-only
// Load one synthetic WAV with the pinned Nota Chamber sources and render it.
// stdout: the state length (u32, 0 when the file is refused), the state, then stereo float PCM.
#include "effects/chamber/Chamber.h"
#include "nota/media/AudioCodecRegistry.h"
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <vector>

// Reads the 44-byte float32 header that telemetry.rs writes. Nota's own codecs need dr_libs.
class SyntheticWav final : public nota::media::IAudioDecoder {
    std::vector<float> samples_;
    nota::media::AudioStreamInfo info_;
    int64_t at_ = 0;

  public:
    bool open(const std::string& path) override {
        std::FILE* file = std::fopen(path.c_str(), "rb");
        if (!file) return false;
        unsigned char head[44];
        bool ok = std::fread(head, 1, sizeof head, file) == sizeof head;
        uint16_t channels = 0;
        uint32_t rate = 0, bytes = 0;
        std::memcpy(&channels, head + 22, 2);
        std::memcpy(&rate, head + 24, 4);
        std::memcpy(&bytes, head + 40, 4);
        samples_.resize(bytes / 4);
        ok = ok && std::fread(samples_.data(), 4, samples_.size(), file) == samples_.size();
        std::fclose(file);
        info_.channels = channels;
        info_.sampleRate = rate;
        info_.totalFrames = channels ? static_cast<int64_t>(samples_.size() / channels) : 0;
        info_.nativeFormat = nota::media::SampleFormat::Float32;
        info_.codecId = "wav";
        return ok && info_.valid();
    }
    void close() noexcept override { samples_.clear(); }
    bool isOpen() const noexcept override { return !samples_.empty(); }
    nota::media::AudioStreamInfo info() const noexcept override { return info_; }
    bool seekToFrame(int64_t frame) override {
        at_ = frame;
        return true;
    }
    int64_t readFrames(int64_t limit, float* out) override {
        const int64_t count = std::min(limit, info_.totalFrames - at_);
        std::copy_n(samples_.data() + at_ * info_.channels, count * info_.channels, out);
        at_ += count;
        return count;
    }
};

void nota::media::registerBuiltinAudioCodecs() {
    AudioCodecRegistry::instance().registerDecoder(
        {"wav", "WAV", {"wav"}, true, false}, [] { return std::make_unique<SyntheticWav>(); });
}

int main(int argc, char** argv) {
    if (argc < 4 || argc % 2 != 0) {
        std::fputs("usage: oracle WAV RATE FRAMES [INDEX VALUE]...\n", stderr);
        return 2;
    }
    nota::media::registerBuiltinAudioCodecs();
    const int rate = std::atoi(argv[2]), frames = std::atoi(argv[3]);
    nota::Chamber device;
    for (int arg = 4; arg < argc; arg += 2) device.setParam(std::atoi(argv[arg]), std::strtof(argv[arg + 1], nullptr));
    std::vector<uint8_t> state;
    if (device.loadFile(argv[1])) state = device.getState();
    const auto size = static_cast<uint32_t>(state.size());
    std::fwrite(&size, 4, 1, stdout);
    std::fwrite(state.data(), 1, size, stdout);
    if (!size) return 0;
    device.setSampleRate(rate, 128);
    device.setTransport(0.0, rate * 0.5, true);
    for (int start = 0; start < frames; start += 128) {
        float audio[256] = {};
        const int count = std::min(128, frames - start);
        for (int i = 0; i < count && start + i < 4096; ++i) {
            const uint32_t noise = static_cast<uint32_t>(start + i) * 1664525u + 1013904223u;
            audio[2 * i] = (static_cast<float>((noise >> 16) & 255) - 127.5f) / 256.0f;
            audio[2 * i + 1] = (static_cast<float>((noise >> 24) & 255) - 127.5f) / 256.0f;
        }
        device.process(audio, count);
        std::fwrite(audio, sizeof(float), static_cast<size_t>(count) * 2, stdout);
    }
    return std::ferror(stdout) ? 1 : 0;
}
