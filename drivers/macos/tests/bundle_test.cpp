// Loads the built bundle through CFPlugIn, as coreaudiod does, and drives it
// with a stand-in host. Nothing is installed and no audio device is touched.
#include "DeviceClock.hpp"
#include "check.hpp"
#include "probe.hpp"

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach_time.h>

#include <atomic>
#include <chrono>
#include <cstring>
#include <future>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

// Called by the system allocator on every allocation and free, when set.
extern "C" void (*malloc_logger)(
    uint32_t, uintptr_t, uintptr_t, uintptr_t, uintptr_t, uint32_t);

namespace {

AudioServerPlugInDriverRef driver = nullptr;
AudioObjectID device = 0;
std::mutex pendingChangesMutex;
std::vector<std::pair<UInt64, void*>> pendingChanges;
std::atomic<int> allocations{0};

void CountAllocation(uint32_t, uintptr_t, uintptr_t, uintptr_t, uintptr_t, uint32_t)
{
    allocations.fetch_add(1);
}

const AudioServerPlugInHostInterface host = {
    [](AudioServerPlugInHostRef, AudioObjectID, UInt32,
        const AudioObjectPropertyAddress*) -> OSStatus { return 0; },
    [](AudioServerPlugInHostRef, CFStringRef, CFPropertyListRef* out) -> OSStatus {
        *out = nullptr;
        return 0;
    },
    [](AudioServerPlugInHostRef, CFStringRef, CFPropertyListRef) -> OSStatus { return 0; },
    [](AudioServerPlugInHostRef, CFStringRef) -> OSStatus { return 0; },
    [](AudioServerPlugInHostRef, AudioObjectID, UInt64 action, void* info) -> OSStatus {
        const std::lock_guard lock(pendingChangesMutex);
        pendingChanges.emplace_back(action, info);
        return 0;
    },
};

void Load(const char* path)
{
    const CFURLRef url = CFURLCreateFromFileSystemRepresentation(
        nullptr, reinterpret_cast<const UInt8*>(path), CFIndex(strlen(path)), true);
    const CFPlugInRef plugin = CFPlugInCreate(nullptr, url);
    CHECK(plugin != nullptr);
    const CFArrayRef factories =
        CFPlugInFindFactoriesForPlugInTypeInPlugIn(kAudioServerPlugInTypeUUID, plugin);
    CHECK(factories != nullptr && CFArrayGetCount(factories) == 1);
    auto** unknown = static_cast<IUnknownVTbl**>(CFPlugInInstanceCreate(nullptr,
        CFUUIDRef(CFArrayGetValueAtIndex(factories, 0)), kAudioServerPlugInTypeUUID));
    CHECK(unknown != nullptr);
    CHECK((*unknown)->QueryInterface(unknown,
              CFUUIDGetUUIDBytes(kAudioServerPlugInDriverInterfaceUUID),
              reinterpret_cast<LPVOID*>(&driver)) == 0);
    CHECK((*driver)->Initialize(driver, &host) == 0);
}

template <class T>
std::vector<T> Get(AudioObjectID object, AudioObjectPropertySelector selector,
    AudioObjectPropertyScope scope = kAudioObjectPropertyScopeGlobal)
{
    const AudioObjectPropertyAddress address = {selector, scope, 0};
    UInt32 size = 0;
    CHECK((*driver)->GetPropertyDataSize(
              driver, object, 0, &address, 0, nullptr, &size) == 0);
    std::vector<T> values(size / sizeof(T));
    CHECK((*driver)->GetPropertyData(driver, object, 0, &address, 0, nullptr, size, &size,
              values.data()) == 0);
    values.resize(size / sizeof(T));
    return values;
}

// Asks for a change. The host must then perform it.
template <class T>
OSStatus Request(AudioObjectID object, AudioObjectPropertySelector selector, const T& value)
{
    const AudioObjectPropertyAddress address = {selector, kAudioObjectPropertyScopeGlobal, 0};
    return (*driver)->SetPropertyData(
        driver, object, 0, &address, 0, nullptr, sizeof(T), &value);
}

void PerformPendingChanges()
{
    std::vector<std::pair<UInt64, void*>> changes;
    {
        const std::lock_guard lock(pendingChangesMutex);
        changes.swap(pendingChanges);
    }
    for (const auto& [action, info] : changes) {
        CHECK((*driver)->PerformDeviceConfigurationChange(driver, device, action, info) == 0);
    }
}

template <class T>
OSStatus Set(AudioObjectID object, AudioObjectPropertySelector selector, const T& value)
{
    const OSStatus status = Request(object, selector, value);
    PerformPendingChanges();
    return status;
}

AudioObjectID StreamOf(AudioObjectPropertyScope scope)
{
    const auto streams = Get<AudioObjectID>(device, kAudioDevicePropertyStreams, scope);
    CHECK(streams.size() == 1);
    return streams[0];
}

std::string Text(AudioObjectPropertySelector selector)
{
    char text[128] = {};
    CHECK(CFStringGetCString(
        Get<CFStringRef>(device, selector)[0], text, sizeof text, kCFStringEncodingUTF8));
    return text;
}

void Io(UInt32 operation, Float64 time, std::vector<Float32>& samples, UInt32 channels)
{
    AudioServerPlugInIOCycleInfo cycle = {};
    cycle.mInputTime.mSampleTime = time;
    cycle.mOutputTime.mSampleTime = time;
    const bool reading = operation == kAudioServerPlugInIOOperationReadInput;
    const auto stream = StreamOf(
        reading ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput);
    const UInt32 frames = UInt32(samples.size()) / channels;
    Boolean will = false;
    Boolean inPlace = false;
    Float64 sampleTime = 0;
    UInt64 hostTime = 0;
    UInt64 seed = 0;

    malloc_logger = CountAllocation;
    allocations = 0;
    probe::locks = 0;
    probe::countLocks = true;
    OSStatus status = (*driver)->GetZeroTimeStamp(
        driver, device, 1, &sampleTime, &hostTime, &seed);
    status |= (*driver)->WillDoIOOperation(driver, device, 1, operation, &will, &inPlace);
    status |= (*driver)->BeginIOOperation(driver, device, 1, operation, frames, &cycle);
    status |= (*driver)->DoIOOperation(driver, device, stream, 1, operation, frames, &cycle,
        samples.data(), nullptr);
    status |= (*driver)->EndIOOperation(driver, device, 1, operation, frames, &cycle);
    probe::countLocks = false;
    malloc_logger = nullptr;

    CHECK(status == 0);
    CHECK(will && inPlace);
    CHECK(allocations == 0);
    CHECK(probe::locks == 0);
}

void device_describes_itself()
{
    const auto devices = Get<AudioObjectID>(
        kAudioObjectPlugInObject, kAudioPlugInPropertyDeviceList);
    CHECK(devices.size() == 1);
    device = devices[0];
    CHECK(Text(kAudioDevicePropertyDeviceUID) == "QuietbusMic_UID");
    CHECK(Text(kAudioObjectPropertyName) == "Quietbus Mic");
    CHECK(Get<UInt32>(device, kAudioDevicePropertyTransportType)[0] ==
          kAudioDeviceTransportTypeVirtual);
    CHECK(Get<AudioValueRange>(device, kAudioDevicePropertyAvailableNominalSampleRates)
              .size() == 2);
    for (const auto scope :
        {kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput}) {
        CHECK(Get<UInt32>(device, kAudioDevicePropertyLatency, scope)[0] == 0);
        CHECK(Get<UInt32>(device, kAudioDevicePropertySafetyOffset, scope)[0] == 0);
        CHECK(Get<AudioStreamRangedDescription>(
                  StreamOf(scope), kAudioStreamPropertyAvailablePhysicalFormats)
                  .size() == 4);
    }
}

void only_the_input_side_can_be_a_default_device()
{
    constexpr auto selector = kAudioDevicePropertyDeviceCanBeDefaultDevice;
    CHECK(Get<UInt32>(device, selector, kAudioObjectPropertyScopeInput)[0] == 1);
    CHECK(Get<UInt32>(device, selector, kAudioObjectPropertyScopeOutput)[0] == 0);
}

void CheckFormat(Float64 rate, UInt32 channels)
{
    CHECK(Get<Float64>(device, kAudioDevicePropertyNominalSampleRate)[0] == rate);
    for (const auto scope :
        {kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput}) {
        for (const auto selector :
            {kAudioStreamPropertyPhysicalFormat, kAudioStreamPropertyVirtualFormat}) {
            const auto format =
                Get<AudioStreamBasicDescription>(StreamOf(scope), selector)[0];
            CHECK(format.mSampleRate == rate);
            CHECK(format.mChannelsPerFrame == channels);
            CHECK(format.mBitsPerChannel == 32);
            CHECK(format.mFormatFlags & kAudioFormatFlagIsFloat);
        }
    }
}

void both_sides_always_share_one_format()
{
    CheckFormat(48000, 2);
    CHECK(Set(device, kAudioDevicePropertyNominalSampleRate, Float64(44100)) == 0);
    CheckFormat(44100, 2);

    const auto input = StreamOf(kAudioObjectPropertyScopeInput);
    const auto formats = Get<AudioStreamRangedDescription>(
        input, kAudioStreamPropertyAvailablePhysicalFormats);
    for (const auto& format : formats) {
        CHECK(Set(input, kAudioStreamPropertyPhysicalFormat, format.mFormat) == 0);
        CheckFormat(format.mFormat.mSampleRate, format.mFormat.mChannelsPerFrame);
    }
}

void unsupported_formats_are_refused()
{
    CheckFormat(48000, 2);
    CHECK(Set(device, kAudioDevicePropertyNominalSampleRate, Float64(96000)) != 0);
    auto format = Get<AudioStreamBasicDescription>(
        StreamOf(kAudioObjectPropertyScopeInput), kAudioStreamPropertyPhysicalFormat)[0];
    format.mBitsPerChannel = 16;
    CHECK(Set(StreamOf(kAudioObjectPropertyScopeInput), kAudioStreamPropertyPhysicalFormat,
              format) != 0);
    CheckFormat(48000, 2);
}

void output_reaches_the_input_unchanged()
{
    const auto input = StreamOf(kAudioObjectPropertyScopeInput);
    for (const auto& format : Get<AudioStreamRangedDescription>(
             input, kAudioStreamPropertyAvailablePhysicalFormats)) {
        CHECK(Set(input, kAudioStreamPropertyPhysicalFormat, format.mFormat) == 0);
        const UInt32 channels = format.mFormat.mChannelsPerFrame;
        CHECK((*driver)->StartIO(driver, device, 1) == 0);

        std::vector<Float32> played(64 * channels);
        for (std::size_t i = 0; i < played.size(); ++i) {
            played[i] = 0.001f * Float32(i + 1);
        }
        const std::vector<Float32> silence(played.size(), 0.0f);
        std::vector<Float32> recorded(played.size(), 9.0f);

        Io(kAudioServerPlugInIOOperationReadInput, 128, recorded, channels);
        CHECK(recorded == silence);
        auto buffer = played;
        Io(kAudioServerPlugInIOOperationWriteMix, 128, buffer, channels);
        Io(kAudioServerPlugInIOOperationReadInput, 128, recorded, channels);
        CHECK(recorded == played);
        Io(kAudioServerPlugInIOOperationReadInput, 192, recorded, channels);
        CHECK(recorded == silence);

        // After a restart, nothing from the last call may leak out.
        CHECK((*driver)->StopIO(driver, device, 1) == 0);
        CHECK((*driver)->StartIO(driver, device, 1) == 0);
        Io(kAudioServerPlugInIOOperationReadInput, 128, recorded, channels);
        CHECK(recorded == silence);
        CHECK((*driver)->StopIO(driver, device, 1) == 0);
    }
}

// Core Audio may perform a change on another thread than the one asking for it.
void format_changes_on_two_threads_do_not_deadlock()
{
    constexpr int kRounds = 2000;
    const auto streams = {StreamOf(kAudioObjectPropertyScopeInput),
        StreamOf(kAudioObjectPropertyScopeOutput)};
    const auto formats = Get<AudioStreamRangedDescription>(
        *streams.begin(), kAudioStreamPropertyAvailablePhysicalFormats);
    std::atomic<bool> asking{true};
    std::promise<void> asked;
    std::promise<void> performed;

    std::thread asker([&] {
        for (int round = 0; round < kRounds; ++round) {
            const auto& format = formats[std::size_t(round) % formats.size()].mFormat;
            for (const AudioObjectID stream : streams) {
                CHECK(Request(stream, kAudioStreamPropertyPhysicalFormat, format) == 0);
                CHECK(Request(stream, kAudioStreamPropertyVirtualFormat, format) == 0);
            }
            CHECK(Request(device, kAudioDevicePropertyNominalSampleRate,
                      format.mSampleRate) == 0);
        }
        asking = false;
        asked.set_value();
    });
    std::thread performer([&] {
        while (asking) {
            PerformPendingChanges();
        }
        PerformPendingChanges();
        performed.set_value();
    });

    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(20);
    CHECK(asked.get_future().wait_until(deadline) == std::future_status::ready);
    CHECK(performed.get_future().wait_until(deadline) == std::future_status::ready);
    asker.join();
    performer.join();

    const auto last = Get<AudioStreamBasicDescription>(
        *streams.begin(), kAudioStreamPropertyPhysicalFormat)[0];
    CheckFormat(last.mSampleRate, last.mChannelsPerFrame);
}

void io_on_an_unknown_object_is_refused()
{
    const AudioObjectID stream = StreamOf(kAudioObjectPropertyScopeInput);
    constexpr UInt32 operation = kAudioServerPlugInIOOperationReadInput;
    const AudioServerPlugInIOCycleInfo cycle = {};
    Float64 sampleTime = 0;
    UInt64 hostTime = 0;
    UInt64 seed = 0;
    Boolean will = false;
    Boolean inPlace = false;
    Float32 sample = 9.0f;
    for (const AudioObjectID object : {AudioObjectID(kAudioObjectUnknown), stream}) {
        CHECK((*driver)->GetZeroTimeStamp(driver, object, 1, &sampleTime, &hostTime,
                  &seed) == kAudioHardwareBadObjectError);
        CHECK((*driver)->WillDoIOOperation(driver, object, 1, operation, &will, &inPlace) ==
              kAudioHardwareBadObjectError);
        CHECK((*driver)->BeginIOOperation(driver, object, 1, operation, 1, &cycle) ==
              kAudioHardwareBadObjectError);
        CHECK((*driver)->DoIOOperation(driver, object, stream, 1, operation, 1, &cycle,
                  &sample, nullptr) == kAudioHardwareBadObjectError);
        CHECK((*driver)->EndIOOperation(driver, object, 1, operation, 1, &cycle) ==
              kAudioHardwareBadObjectError);
    }
    CHECK(sample == 9.0f);
}

void every_way_to_get_the_interface_gives_the_same_one()
{
    for (const CFUUIDRef uuid : {IUnknownUUID, kAudioServerPlugInDriverInterfaceUUID}) {
        LPVOID found = nullptr;
        CHECK((*driver)->QueryInterface(driver, CFUUIDGetUUIDBytes(uuid), &found) == 0);
        CHECK(found == driver);
        (*driver)->Release(driver);
    }
    LPVOID found = nullptr;
    CHECK((*driver)->QueryInterface(
              driver, CFUUIDGetUUIDBytes(kAudioServerPlugInTypeUUID), &found) != 0);
    CHECK(found == nullptr);
}

void nothing_is_written_to_the_system_log()
{
    CHECK(probe::logMessages == 0);
}

void a_second_client_shares_the_running_clock()
{
    CHECK((*driver)->StartIO(driver, device, 1) == 0);
    Float64 sample[2] = {};
    UInt64 hostTime[2] = {};
    UInt64 seed[2] = {};
    CHECK((*driver)->GetZeroTimeStamp(
              driver, device, 1, &sample[0], &hostTime[0], &seed[0]) == 0);
    CHECK((*driver)->StartIO(driver, device, 2) == 0);
    CHECK((*driver)->GetZeroTimeStamp(
              driver, device, 2, &sample[1], &hostTime[1], &seed[1]) == 0);
    CHECK(seed[0] == seed[1]);
    CHECK(hostTime[1] <= mach_absolute_time());
    CHECK(Get<UInt32>(device, kAudioDevicePropertyZeroTimeStampPeriod)[0] ==
          quietbus::DeviceClock::kPeriodFrames);
    CHECK((*driver)->StopIO(driver, device, 1) == 0);
    CHECK((*driver)->StopIO(driver, device, 2) == 0);
}

} // namespace

int main(int argc, char** argv)
{
    CHECK(argc == 2);
    Load(argv[1]);
    RUN(device_describes_itself);
    RUN(only_the_input_side_can_be_a_default_device);
    RUN(both_sides_always_share_one_format);
    RUN(unsupported_formats_are_refused);
    RUN(output_reaches_the_input_unchanged);
    RUN(a_second_client_shares_the_running_clock);
    RUN(io_on_an_unknown_object_is_refused);
    RUN(every_way_to_get_the_interface_gives_the_same_one);
    RUN(format_changes_on_two_threads_do_not_deadlock);
    RUN(nothing_is_written_to_the_system_log);
}
