#include "DeviceClock.hpp"
#include "check.hpp"

#include <initializer_list>

using quietbus::DeviceClock;
using quietbus::HostTimebase;

namespace {

constexpr HostTimebase kAppleSilicon{125, 3}; // 24 MHz host ticks
constexpr std::uint64_t kTicksPerSecond = 24'000'000;
constexpr std::uint64_t kPeriod = DeviceClock::kPeriodFrames;

void starts_at_sample_zero()
{
    DeviceClock clock(kAppleSilicon);
    clock.Start(1000, 48000);
    CHECK(clock.At(1000).sampleTime == 0);
    CHECK(clock.At(1000).hostTime == 1000);
    CHECK(clock.At(10).sampleTime == 0); // asked with a time before the start
}

void steps_exactly_on_period_boundaries()
{
    DeviceClock clock(kAppleSilicon);
    clock.Start(1000, 48000);
    const std::uint64_t ticks = kPeriod * 500; // 24 MHz / 48 kHz
    CHECK(clock.At(1000 + ticks - 1).sampleTime == 0);
    CHECK(clock.At(1000 + ticks).sampleTime == kPeriod);
    CHECK(clock.At(1000 + ticks).hostTime == 1000 + ticks);
}

void catches_up_after_long_silence_from_the_host()
{
    DeviceClock clock(kAppleSilicon);
    clock.Start(0, 48000);
    const auto stamp = clock.At(kPeriod * 500 * 1000 + 3);
    CHECK(stamp.sampleTime == kPeriod * 1000);
    CHECK(stamp.hostTime == kPeriod * 500 * 1000);
}

// 44.1 kHz does not divide 24 MHz, so rounding errors would show here.
void does_not_drift_over_a_year()
{
    for (const std::uint32_t rate : {44100u, 48000u}) {
        DeviceClock clock(kAppleSilicon);
        clock.Start(777, rate);
        const std::uint64_t now = 777 + 365ull * 86400 * kTicksPerSecond;
        const auto stamp = clock.At(now);
        CHECK(stamp.hostTime <= now);
        CHECK(now - stamp.hostTime <= kPeriod * kTicksPerSecond / rate + 1);
        using Wide = __int128;
        const Wide error = Wide(stamp.sampleTime) * kTicksPerSecond -
                           Wide(stamp.hostTime - 777) * rate;
        CHECK(error >= 0 && error < rate); // under one host tick
    }
}

void a_restart_begins_a_new_timeline()
{
    DeviceClock clock(kAppleSilicon);
    clock.Start(0, 48000);
    const auto before = clock.At(100 * kTicksPerSecond);
    clock.Start(100 * kTicksPerSecond, 44100);
    const auto after = clock.At(100 * kTicksPerSecond);
    CHECK(after.sampleTime == 0);
    CHECK(after.seed != before.seed);
}

} // namespace

int main()
{
    RUN(starts_at_sample_zero);
    RUN(steps_exactly_on_period_boundaries);
    RUN(catches_up_after_long_silence_from_the_host);
    RUN(does_not_drift_over_a_year);
    RUN(a_restart_begins_a_new_timeline);
}
