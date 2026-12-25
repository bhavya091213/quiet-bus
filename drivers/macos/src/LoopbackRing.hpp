// Carries audio from the device's output side to its input side.
//
// Frames are stored by absolute device time, so a frame written for time T is
// exactly the frame read for time T and the ring adds no delay of its own.
// Times nobody wrote to read as silence. Write() and Read() are wait-free and
// may run at the same time. The driver has one writer: the HAL's mixed output.
#pragma once

#include <algorithm>
#include <array>
#include <atomic>
#include <cstdint>

namespace quietbus {

class LoopbackRing {
public:
    static constexpr std::int64_t kCapacityFrames = 16384;
    static constexpr std::uint32_t kMaxChannels = 2;

    // Forgets all audio and restarts at time zero. Call only while IO is stopped.
    void Reset() noexcept
    {
        for (auto& sample : samples_) {
            sample.store(0.0f, std::memory_order_relaxed);
        }
        reservedEnd_.store(0, std::memory_order_relaxed);
        end_.store(0, std::memory_order_release);
    }

    void Write(std::int64_t start, const float* in, std::uint32_t frames,
        std::uint32_t channels) noexcept
    {
        if (frames == 0 || channels == 0 || channels > kMaxChannels) {
            return;
        }
        const std::int64_t oldEnd = end_.load(std::memory_order_relaxed);
        const std::int64_t newEnd = std::max(oldEnd, start + frames);
        const std::int64_t oldest = newEnd - kCapacityFrames;

        // Announce which old frames are about to be replaced before touching
        // them, so that a late reader can tell its copy is unusable.
        reservedEnd_.store(newEnd, std::memory_order_relaxed);
        std::atomic_thread_fence(std::memory_order_release);

        // Nobody wrote between the last block and this one: make it silent.
        for (std::int64_t t = std::max(oldEnd, oldest); t < start; ++t) {
            for (std::uint32_t c = 0; c < kMaxChannels; ++c) {
                Slot(t, c).store(0.0f, std::memory_order_relaxed);
            }
        }
        for (std::int64_t t = std::max(start, oldest); t < start + frames; ++t) {
            const float* frame = in + (t - start) * channels;
            for (std::uint32_t c = 0; c < channels; ++c) {
                Slot(t, c).store(frame[c], std::memory_order_relaxed);
            }
        }
        end_.store(newEnd, std::memory_order_release);
    }

    void Read(std::int64_t start, float* out, std::uint32_t frames,
        std::uint32_t channels) const noexcept
    {
        if (channels == 0 || channels > kMaxChannels) {
            std::fill_n(out, std::size_t(frames) * channels, 0.0f);
            return;
        }
        const std::int64_t end = end_.load(std::memory_order_acquire);
        const std::int64_t oldest = end - kCapacityFrames;
        for (std::uint32_t i = 0; i < frames; ++i) {
            const std::int64_t t = start + i;
            const bool stored = t >= oldest && t < end;
            for (std::uint32_t c = 0; c < channels; ++c) {
                out[std::size_t(i) * channels + c] =
                    stored ? Slot(t, c).load(std::memory_order_relaxed) : 0.0f;
            }
        }

        // Silence anything the writer started replacing during the copy.
        std::atomic_thread_fence(std::memory_order_acquire);
        const std::int64_t safeFrom =
            reservedEnd_.load(std::memory_order_relaxed) - kCapacityFrames;
        const std::int64_t stale =
            std::clamp<std::int64_t>(safeFrom - start, 0, frames);
        std::fill_n(out, std::size_t(stale) * channels, 0.0f);
    }

private:
    static_assert((kCapacityFrames & (kCapacityFrames - 1)) == 0);
    static_assert(std::atomic<float>::is_always_lock_free);
    static_assert(std::atomic<std::int64_t>::is_always_lock_free);

    static std::size_t Index(std::int64_t time, std::uint32_t channel) noexcept
    {
        const auto frame = std::uint64_t(time) & std::uint64_t(kCapacityFrames - 1);
        return std::size_t(frame) * kMaxChannels + channel;
    }
    std::atomic<float>& Slot(std::int64_t t, std::uint32_t c) noexcept
    {
        return samples_[Index(t, c)];
    }
    const std::atomic<float>& Slot(std::int64_t t, std::uint32_t c) const noexcept
    {
        return samples_[Index(t, c)];
    }

    std::array<std::atomic<float>, std::size_t(kCapacityFrames) * kMaxChannels> samples_{};
    std::atomic<std::int64_t> reservedEnd_{0};
    std::atomic<std::int64_t> end_{0};
};

} // namespace quietbus
