#include "LoopbackRing.hpp"
#include "check.hpp"

#include <atomic>
#include <memory>
#include <thread>
#include <vector>

using quietbus::LoopbackRing;

namespace {

constexpr auto kCapacity = LoopbackRing::kCapacityFrames;

// The sample for time t. Never zero, and exact as a float.
float Tone(std::int64_t t, std::uint32_t channel = 0)
{
    return float((t & 0xFFFFF) + 1) * (channel == 0 ? 1.0f : -1.0f);
}

std::vector<float> Block(std::int64_t start, std::uint32_t frames, std::uint32_t channels)
{
    std::vector<float> block;
    for (std::uint32_t i = 0; i < frames; ++i) {
        for (std::uint32_t c = 0; c < channels; ++c) {
            block.push_back(Tone(start + i, c));
        }
    }
    return block;
}

void Write(LoopbackRing& ring, std::int64_t start, std::uint32_t frames,
    std::uint32_t channels = 1)
{
    ring.Write(start, Block(start, frames, channels).data(), frames, channels);
}

std::vector<float> Read(const LoopbackRing& ring, std::int64_t start,
    std::uint32_t frames, std::uint32_t channels = 1)
{
    std::vector<float> out(std::size_t(frames) * channels, 99.0f);
    ring.Read(start, out.data(), frames, channels);
    return out;
}

std::vector<float> Silence(std::size_t samples) { return std::vector<float>(samples, 0.0f); }

void reads_back_the_same_frames_at_the_same_time()
{
    for (std::uint32_t channels = 1; channels <= 2; ++channels) {
        auto ring = std::make_unique<LoopbackRing>();
        // Uneven block sizes, across several wraps of the ring.
        for (std::int64_t t = 0; t < kCapacity * 3; t += 480) {
            Write(*ring, t, 480, channels);
            CHECK(Read(*ring, t, 480, channels) == Block(t, 480, channels));
        }
        CHECK(Read(*ring, kCapacity * 3 - 700, 300, channels) ==
              Block(kCapacity * 3 - 700, 300, channels));
    }
}

void is_silent_before_anything_is_written()
{
    auto ring = std::make_unique<LoopbackRing>();
    CHECK(Read(*ring, -512, 1024, 2) == Silence(2048));
}

void is_silent_after_the_writer_stops()
{
    auto ring = std::make_unique<LoopbackRing>();
    Write(*ring, 0, 100);
    const auto out = Read(*ring, 50, 100);
    CHECK(std::vector<float>(out.begin(), out.begin() + 50) == Block(50, 50, 1));
    CHECK(std::vector<float>(out.begin() + 50, out.end()) == Silence(50));
    // Exactly one ring later the old audio must not come round again.
    CHECK(Read(*ring, kCapacity, 100) == Silence(100));
}

void gaps_between_writes_are_silent()
{
    auto ring = std::make_unique<LoopbackRing>();
    Write(*ring, 0, kCapacity);
    Write(*ring, kCapacity + 200, 100);
    CHECK(Read(*ring, kCapacity, 200) == Silence(200));
    CHECK(Read(*ring, kCapacity + 200, 100) == Block(kCapacity + 200, 100, 1));

    // A pause longer than the whole ring.
    const std::int64_t later = kCapacity * 10 + 7;
    Write(*ring, later, 64);
    CHECK(Read(*ring, later - 1000, 1000) == Silence(1000));
    CHECK(Read(*ring, later, 64) == Block(later, 64, 1));
}

void overwritten_frames_read_as_silence()
{
    auto ring = std::make_unique<LoopbackRing>();
    Write(*ring, 0, kCapacity);
    Write(*ring, kCapacity, 100);
    CHECK(Read(*ring, 0, 100) == Silence(100));
    CHECK(Read(*ring, 100, 100) == Block(100, 100, 1));
}

void late_writes_do_not_damage_newer_audio()
{
    auto ring = std::make_unique<LoopbackRing>();
    Write(*ring, 0, kCapacity * 2);
    Write(*ring, kCapacity - 50, 100); // the first half is too old to store
    CHECK(Read(*ring, kCapacity, kCapacity) == Block(kCapacity, kCapacity, 1));
}

void oversized_blocks_stay_in_bounds()
{
    auto ring = std::make_unique<LoopbackRing>();
    const std::uint32_t frames = kCapacity + 500;
    Write(*ring, 0, frames, 2);
    const auto out = Read(*ring, 0, frames, 2);
    CHECK(std::vector<float>(out.begin(), out.begin() + 1000) == Silence(1000));
    CHECK(std::vector<float>(out.begin() + 1000, out.end()) == Block(500, kCapacity, 2));
}

void reset_forgets_everything()
{
    auto ring = std::make_unique<LoopbackRing>();
    Write(*ring, 5000, 1000);
    ring->Reset();
    CHECK(Read(*ring, 5000, 1000) == Silence(1000));
    Write(*ring, 0, 100);
    CHECK(Read(*ring, 0, 100) == Block(0, 100, 1));
}

// A reader may get silence when it is lapped, but never audio for another time.
void a_racing_reader_never_gets_the_wrong_audio()
{
    auto ring = std::make_unique<LoopbackRing>();
    std::atomic<std::int64_t> written{0};
    constexpr std::int64_t kTotal = kCapacity * 60; // below Tone's repeat length
    std::thread writer([&] {
        for (std::int64_t t = 0; t < kTotal; t += 256) {
            Write(*ring, t, 256, 2);
            written.store(t + 256, std::memory_order_release);
        }
    });
    std::int64_t heard = 0;
    while (written.load(std::memory_order_acquire) < kTotal) {
        // Aim at the oldest stored frames, where the writer is about to land.
        const std::int64_t start = written.load(std::memory_order_acquire) - kCapacity;
        const auto out = Read(*ring, start, 512, 2);
        for (std::uint32_t i = 0; i < 512; ++i) {
            for (std::uint32_t c = 0; c < 2; ++c) {
                const float got = out[i * 2 + c];
                CHECK(got == 0.0f || got == Tone(start + i, c));
                heard += got != 0.0f;
            }
        }
    }
    writer.join();
    std::printf("   compared %lld samples while racing\n", (long long)heard);
}

} // namespace

int main()
{
    RUN(reads_back_the_same_frames_at_the_same_time);
    RUN(is_silent_before_anything_is_written);
    RUN(is_silent_after_the_writer_stops);
    RUN(gaps_between_writes_are_silent);
    RUN(overwritten_frames_read_as_silence);
    RUN(late_writes_do_not_damage_newer_audio);
    RUN(oversized_blocks_stay_in_bounds);
    RUN(reset_forgets_everything);
    RUN(a_racing_reader_never_gets_the_wrong_audio);
}
