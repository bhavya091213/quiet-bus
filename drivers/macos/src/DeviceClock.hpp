// The one clock shared by the device's input and output sides.
//
// The HAL asks for "zero timestamps": pairs of sample time and host time, one
// per period. Each is computed from the start time with whole-number maths, so
// the clock cannot drift and does not depend on how often the HAL asks.
#pragma once

#include <atomic>
#include <cstdint>

namespace quietbus {

// Nanoseconds per host tick, as reported by mach_timebase_info().
struct HostTimebase {
    std::uint32_t numer;
    std::uint32_t denom;
};

struct ZeroTimestamp {
    std::uint64_t sampleTime;
    std::uint64_t hostTime;
    std::uint64_t seed; // changes whenever the timeline restarts
};

class DeviceClock {
public:
    // Core Audio requires at least 10923 frames.
    static constexpr std::uint32_t kPeriodFrames = 16384;

    explicit DeviceClock(HostTimebase timebase) noexcept : timebase_(timebase) {}

    // Restarts the timeline at sample zero. Call only while IO is stopped.
    void Start(std::uint64_t hostTime, std::uint32_t sampleRate) noexcept
    {
        anchor_.store(hostTime, std::memory_order_relaxed);
        sampleRate_.store(sampleRate, std::memory_order_relaxed);
        seed_.fetch_add(1, std::memory_order_release);
    }

    // The latest period boundary at or before `now`.
    ZeroTimestamp At(std::uint64_t now) const noexcept
    {
        const std::uint64_t seed = seed_.load(std::memory_order_acquire);
        const std::uint64_t anchor = anchor_.load(std::memory_order_relaxed);
        const std::uint32_t rate = sampleRate_.load(std::memory_order_relaxed);

        // One period lasts ticksNumer / ticksDenom host ticks.
        const Wide ticksNumer = Wide(kPeriodFrames) * kNanosPerSecond * timebase_.denom;
        const Wide ticksDenom = Wide(rate) * timebase_.numer;
        const std::uint64_t elapsed = now > anchor ? now - anchor : 0;
        const auto periods = std::uint64_t(elapsed * ticksDenom / ticksNumer);

        return {periods * kPeriodFrames,
            anchor + std::uint64_t(periods * ticksNumer / ticksDenom), seed};
    }

private:
    using Wide = unsigned __int128;
    static constexpr std::uint64_t kNanosPerSecond = 1'000'000'000;

    const HostTimebase timebase_;
    std::atomic<std::uint64_t> anchor_{0};
    std::atomic<std::uint32_t> sampleRate_{48000};
    std::atomic<std::uint64_t> seed_{0};
};

} // namespace quietbus
