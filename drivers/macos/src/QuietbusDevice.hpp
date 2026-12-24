// The "Quietbus Mic" device: whatever is played into its output side can be
// recorded from its input side. It applies no effects.
#pragma once

#include "DeviceClock.hpp"
#include "LoopbackRing.hpp"

#include <aspl/Device.hpp>
#include <aspl/Stream.hpp>

#include <atomic>
#include <memory>

namespace quietbus {

inline constexpr char kDeviceName[] = "Quietbus Mic";
inline constexpr char kDeviceUID[] = "QuietbusMic_UID";

class QuietbusStream;

class QuietbusDevice final : public aspl::Device {
public:
    static std::shared_ptr<QuietbusDevice> Create(std::shared_ptr<const aspl::Context>);

    explicit QuietbusDevice(std::shared_ptr<const aspl::Context>);

    // Both sides always share one format, because they share one ring.
    void ApplyFormat(UInt32 sampleRate, UInt32 channels);

    UInt32 GetPreferredChannelCount() const override { return channels_.load(); }

    OSStatus GetPropertyData(AudioObjectID, pid_t, const AudioObjectPropertyAddress*,
        UInt32, const void*, UInt32, UInt32*, void*) const override;

    // Real-time methods. libASPL's versions take a mutex, and so does the way
    // it finds the device. DriverInterface.cpp calls these directly instead.
    OSStatus GetZeroTimeStamp(AudioObjectID, UInt32, Float64*, UInt64*, UInt64*) override;
    OSStatus WillDoIOOperation(AudioObjectID, UInt32, UInt32, Boolean*, Boolean*) override;
    OSStatus BeginIOOperation(AudioObjectID, UInt32, UInt32, UInt32,
        const AudioServerPlugInIOCycleInfo*) override;
    OSStatus DoIOOperation(AudioObjectID, AudioObjectID, UInt32, UInt32, UInt32,
        const AudioServerPlugInIOCycleInfo*, void*, void*) override;
    OSStatus EndIOOperation(AudioObjectID, UInt32, UInt32, UInt32,
        const AudioServerPlugInIOCycleInfo*) override;

protected:
    OSStatus SetNominalSampleRateImpl(Float64 rate) override;
    OSStatus StartIOImpl(UInt32 clientID, UInt32 startCount) override;

private:
    LoopbackRing ring_;
    DeviceClock clock_;
    std::atomic<UInt32> channels_;
    std::shared_ptr<QuietbusStream> input_;
    std::shared_ptr<QuietbusStream> output_;
};

} // namespace quietbus
