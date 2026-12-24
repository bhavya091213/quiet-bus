#include "QuietbusDevice.hpp"

#include <mach/mach_time.h>

#include <algorithm>
#include <cmath>
#include <vector>

namespace quietbus {

namespace {

constexpr UInt32 kSampleRates[] = {44100, 48000};
constexpr UInt32 kDefaultSampleRate = 48000;
constexpr UInt32 kDefaultChannels = 2;

// Larger sample times cannot be whole numbers in a Float64.
constexpr Float64 kMaxSampleTime = 9007199254740992.0;

HostTimebase ReadTimebase()
{
    mach_timebase_info_data_t info = {};
    mach_timebase_info(&info);
    return {info.numer, info.denom};
}

aspl::DeviceParameters MakeDeviceParameters()
{
    aspl::DeviceParameters params;
    params.Name = kDeviceName;
    params.Manufacturer = "Quietbus";
    params.DeviceUID = kDeviceUID;
    params.ModelUID = "QuietbusMic_Model";
    params.SampleRate = kDefaultSampleRate;
    params.ChannelCount = kDefaultChannels;
    params.Latency = 0;
    params.SafetyOffset = 0;
    params.ZeroTimeStampPeriod = DeviceClock::kPeriodFrames;
    // Our timestamps are exact, so the HAL has nothing to smooth.
    params.ClockAlgorithm = kAudioDeviceClockAlgorithmRaw;
    params.CanBeDefaultForSystemSounds = false;
    return params;
}

AudioStreamBasicDescription MakeFormat(UInt32 sampleRate, UInt32 channels)
{
    const UInt32 bytesPerFrame = channels * UInt32(sizeof(Float32));
    AudioStreamBasicDescription format = {};
    format.mSampleRate = sampleRate;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = kAudioFormatFlagsNativeFloatPacked;
    format.mBitsPerChannel = 32;
    format.mChannelsPerFrame = channels;
    format.mBytesPerFrame = bytesPerFrame;
    format.mFramesPerPacket = 1;
    format.mBytesPerPacket = bytesPerFrame;
    return format;
}

std::vector<AudioStreamRangedDescription> AllFormats()
{
    std::vector<AudioStreamRangedDescription> formats;
    for (const UInt32 rate : kSampleRates) {
        for (UInt32 channels = 1; channels <= LoopbackRing::kMaxChannels; ++channels) {
            formats.push_back({MakeFormat(rate, channels), {Float64(rate), Float64(rate)}});
        }
    }
    return formats;
}

bool IsSameFormat(
    const AudioStreamBasicDescription& a, const AudioStreamBasicDescription& b)
{
    return a.mSampleRate == b.mSampleRate && a.mFormatID == b.mFormatID &&
           a.mFormatFlags == b.mFormatFlags && a.mBytesPerPacket == b.mBytesPerPacket &&
           a.mFramesPerPacket == b.mFramesPerPacket &&
           a.mBytesPerFrame == b.mBytesPerFrame &&
           a.mChannelsPerFrame == b.mChannelsPerFrame &&
           a.mBitsPerChannel == b.mBitsPerChannel;
}

bool IsSupportedFormat(const AudioStreamBasicDescription& format)
{
    const auto formats = AllFormats();
    return std::any_of(formats.begin(), formats.end(),
        [&](const auto& supported) { return IsSameFormat(supported.mFormat, format); });
}

aspl::StreamParameters MakeStreamParameters(aspl::Direction direction)
{
    aspl::StreamParameters params;
    params.Direction = direction;
    params.Format = MakeFormat(kDefaultSampleRate, kDefaultChannels);
    return params;
}

bool IsUsableTime(Float64 time)
{
    return std::isfinite(time) && std::fabs(time) < kMaxSampleTime;
}

} // namespace

// A stream whose format changes are applied to the whole device.
class QuietbusStream final : public aspl::Stream {
public:
    QuietbusStream(std::shared_ptr<const aspl::Context> context,
        const std::shared_ptr<QuietbusDevice>& device, aspl::Direction direction)
        : Stream(std::move(context), device, MakeStreamParameters(direction))
        , device_(device)
    {
    }

    std::vector<AudioStreamRangedDescription> GetAvailablePhysicalFormats() const override
    {
        return AllFormats();
    }
    std::vector<AudioStreamRangedDescription> GetAvailableVirtualFormats() const override
    {
        return AllFormats();
    }

    void Store(const AudioStreamBasicDescription& format)
    {
        Stream::SetPhysicalFormatImpl(format);
        Stream::SetVirtualFormatImpl(format);
        NotifyPropertyChanged(kAudioStreamPropertyPhysicalFormat);
        NotifyPropertyChanged(kAudioStreamPropertyVirtualFormat);
    }

    // libASPL's format setters lock the stream and then the device. Performing
    // the change locks them the other way round, so the two can deadlock. This
    // locks only the device.
    OSStatus SetPropertyData(AudioObjectID objectID, pid_t clientPID,
        const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
        const void* qualifier, UInt32 dataSize, const void* data) override
    {
        const bool isFormat = objectID == GetID() && address &&
                              (address->mSelector == kAudioStreamPropertyPhysicalFormat ||
                                  address->mSelector == kAudioStreamPropertyVirtualFormat);
        if (!isFormat) {
            return Stream::SetPropertyData(
                objectID, clientPID, address, qualifierSize, qualifier, dataSize, data);
        }
        if (dataSize != sizeof(AudioStreamBasicDescription)) {
            return kAudioHardwareBadPropertySizeError;
        }
        if (!data) {
            return kAudioHardwareIllegalOperationError;
        }
        return RequestFormat(*static_cast<const AudioStreamBasicDescription*>(data));
    }

private:
    OSStatus RequestFormat(const AudioStreamBasicDescription& format)
    {
        // Both formats are always equal, so checking one is enough.
        if (IsSameFormat(format, GetPhysicalFormat())) {
            return kAudioHardwareNoError;
        }
        if (!IsSupportedFormat(format)) {
            return kAudioDeviceUnsupportedFormatError;
        }
        const auto device = device_.lock();
        if (!device) {
            return kAudioHardwareBadDeviceError;
        }
        // The device outlives its own queue of changes.
        device->RequestConfigurationChange([target = device.get(), format] {
            target->ApplyFormat(UInt32(format.mSampleRate), format.mChannelsPerFrame);
        });
        return kAudioHardwareNoError;
    }

    const std::weak_ptr<QuietbusDevice> device_;
};

std::shared_ptr<QuietbusDevice> QuietbusDevice::Create(
    std::shared_ptr<const aspl::Context> context)
{
    auto device = std::make_shared<QuietbusDevice>(context);
    device->input_ =
        std::make_shared<QuietbusStream>(context, device, aspl::Direction::Input);
    device->output_ =
        std::make_shared<QuietbusStream>(context, device, aspl::Direction::Output);
    device->AddStreamAsync(device->input_);
    device->AddStreamAsync(device->output_);

    std::vector<AudioValueRange> rates;
    for (const UInt32 rate : kSampleRates) {
        rates.push_back({Float64(rate), Float64(rate)});
    }
    device->SetAvailableSampleRatesAsync(rates);
    return device;
}

QuietbusDevice::QuietbusDevice(std::shared_ptr<const aspl::Context> context)
    : Device(std::move(context), MakeDeviceParameters())
    , clock_(ReadTimebase())
    , channels_(kDefaultChannels)
{
}

void QuietbusDevice::ApplyFormat(UInt32 sampleRate, UInt32 channels)
{
    // The HAL stops IO around configuration changes, so nothing reads or writes
    // audio here. The clock and ring restart when IO does.
    const bool rateChanged = GetNominalSampleRate() != sampleRate;
    if (!rateChanged && channels_.load() == channels) {
        return; // an earlier queued change already did this
    }
    Device::SetNominalSampleRateImpl(sampleRate);
    channels_.store(channels);

    const auto format = MakeFormat(sampleRate, channels);
    input_->Store(format);
    output_->Store(format);
    if (rateChanged) {
        NotifyPropertyChanged(kAudioDevicePropertyNominalSampleRate);
    }
}

OSStatus QuietbusDevice::SetNominalSampleRateImpl(Float64 rate)
{
    ApplyFormat(UInt32(rate), channels_.load());
    return kAudioHardwareNoError;
}

OSStatus QuietbusDevice::GetPropertyData(AudioObjectID objectID, pid_t clientPID,
    const AudioObjectPropertyAddress* address, UInt32 qualifierSize, const void* qualifier,
    UInt32 inDataSize, UInt32* outDataSize, void* outData) const
{
    const OSStatus status = Device::GetPropertyData(objectID, clientPID, address,
        qualifierSize, qualifier, inDataSize, outDataSize, outData);

    // As the default output it would send every sound on the Mac to the call.
    if (status == kAudioHardwareNoError && address && outData &&
        inDataSize >= sizeof(UInt32) &&
        address->mSelector == kAudioDevicePropertyDeviceCanBeDefaultDevice &&
        address->mScope == kAudioObjectPropertyScopeOutput) {
        *static_cast<UInt32*>(outData) = 0;
    }
    return status;
}

OSStatus QuietbusDevice::StartIOImpl(UInt32 clientID, UInt32 startCount)
{
    if (startCount == 0) {
        ring_.Reset();
        clock_.Start(mach_absolute_time(), UInt32(GetNominalSampleRate()));
    }
    return Device::StartIOImpl(clientID, startCount);
}

// Everything below runs on real-time threads.

OSStatus QuietbusDevice::GetZeroTimeStamp(AudioObjectID, UInt32, Float64* outSampleTime,
    UInt64* outHostTime, UInt64* outSeed)
{
    const ZeroTimestamp stamp = clock_.At(mach_absolute_time());
    *outSampleTime = Float64(stamp.sampleTime);
    *outHostTime = stamp.hostTime;
    *outSeed = stamp.seed;
    return kAudioHardwareNoError;
}

OSStatus QuietbusDevice::WillDoIOOperation(AudioObjectID, UInt32, UInt32 operationID,
    Boolean* outWillDo, Boolean* outWillDoInPlace)
{
    *outWillDo = operationID == kAudioServerPlugInIOOperationReadInput ||
                 operationID == kAudioServerPlugInIOOperationWriteMix;
    *outWillDoInPlace = true;
    return kAudioHardwareNoError;
}

OSStatus QuietbusDevice::BeginIOOperation(
    AudioObjectID, UInt32, UInt32, UInt32, const AudioServerPlugInIOCycleInfo*)
{
    return kAudioHardwareNoError;
}

OSStatus QuietbusDevice::DoIOOperation(AudioObjectID, AudioObjectID, UInt32,
    UInt32 operationID, UInt32 frames, const AudioServerPlugInIOCycleInfo* cycle,
    void* mainBuffer, void*)
{
    auto* samples = static_cast<Float32*>(mainBuffer);
    const UInt32 channels = channels_.load(std::memory_order_relaxed);

    if (operationID == kAudioServerPlugInIOOperationReadInput) {
        const Float64 time = cycle->mInputTime.mSampleTime;
        if (IsUsableTime(time)) {
            ring_.Read(std::llround(time), samples, frames, channels);
        } else {
            std::fill_n(samples, std::size_t(frames) * channels, 0.0f);
        }
    } else if (operationID == kAudioServerPlugInIOOperationWriteMix) {
        const Float64 time = cycle->mOutputTime.mSampleTime;
        if (IsUsableTime(time)) {
            ring_.Write(std::llround(time), samples, frames, channels);
        }
    }
    return kAudioHardwareNoError;
}

OSStatus QuietbusDevice::EndIOOperation(
    AudioObjectID, UInt32, UInt32, UInt32, const AudioServerPlugInIOCycleInfo*)
{
    return kAudioHardwareNoError;
}

} // namespace quietbus
