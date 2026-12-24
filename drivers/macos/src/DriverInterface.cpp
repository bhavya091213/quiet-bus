#include "DriverInterface.hpp"

#include <utility>

namespace quietbus {

namespace {

struct Wrapper {
    AudioServerPlugInDriverInterface table;
    AudioServerPlugInDriverInterface* tablePointer; // Core Audio's reference points here
    AudioServerPlugInDriverRef libaspl;
    std::shared_ptr<QuietbusDevice> device;
    AudioObjectID deviceID;
};

// Set once, before Core Audio has a reference to call through. Never freed.
Wrapper* wrapper = nullptr;

// Passes a call on to libASPL, which finds its driver from the reference it is
// given. It must therefore get its own reference, not ours.
template <auto Entry, class Function = decltype(Entry)>
struct Forward;

template <auto Entry, class Result, class Ref, class... Args>
struct Forward<Entry, Result (*AudioServerPlugInDriverInterface::*)(Ref, Args...)> {
    static Result Call(Ref, Args... args)
    {
        return ((*wrapper->libaspl)->*Entry)(wrapper->libaspl, args...);
    }
};

HRESULT QueryInterface(void*, REFIID uuid, LPVOID* outInterface)
{
    const HRESULT result =
        (*wrapper->libaspl)->QueryInterface(wrapper->libaspl, uuid, outInterface);
    if (result == S_OK) {
        *outInterface = &wrapper->tablePointer;
    }
    return result;
}

// Everything below runs on real-time threads.

template <auto Method, class Function = decltype(Method)>
struct Realtime;

template <auto Method, class... Args>
struct Realtime<Method, OSStatus (QuietbusDevice::*)(AudioObjectID, Args...)> {
    static OSStatus Call(AudioServerPlugInDriverRef, AudioObjectID object, Args... args)
    {
        if (object != wrapper->deviceID) {
            return kAudioHardwareBadObjectError;
        }
        return ((*wrapper->device).*Method)(object, args...);
    }
};

} // namespace

AudioServerPlugInDriverRef MakeDriverInterface(
    AudioServerPlugInDriverRef libasplDriver, std::shared_ptr<QuietbusDevice> device)
{
    using Table = AudioServerPlugInDriverInterface;
    const AudioObjectID deviceID = device->GetID();
    wrapper = new Wrapper{
        {
            nullptr,
            QueryInterface,
            Forward<&Table::AddRef>::Call,
            Forward<&Table::Release>::Call,
            Forward<&Table::Initialize>::Call,
            Forward<&Table::CreateDevice>::Call,
            Forward<&Table::DestroyDevice>::Call,
            Forward<&Table::AddDeviceClient>::Call,
            Forward<&Table::RemoveDeviceClient>::Call,
            Forward<&Table::PerformDeviceConfigurationChange>::Call,
            Forward<&Table::AbortDeviceConfigurationChange>::Call,
            Forward<&Table::HasProperty>::Call,
            Forward<&Table::IsPropertySettable>::Call,
            Forward<&Table::GetPropertyDataSize>::Call,
            Forward<&Table::GetPropertyData>::Call,
            Forward<&Table::SetPropertyData>::Call,
            Forward<&Table::StartIO>::Call,
            Forward<&Table::StopIO>::Call,
            Realtime<&QuietbusDevice::GetZeroTimeStamp>::Call,
            Realtime<&QuietbusDevice::WillDoIOOperation>::Call,
            Realtime<&QuietbusDevice::BeginIOOperation>::Call,
            Realtime<&QuietbusDevice::DoIOOperation>::Call,
            Realtime<&QuietbusDevice::EndIOOperation>::Call,
        },
        nullptr,
        libasplDriver,
        std::move(device),
        deviceID,
    };
    wrapper->tablePointer = &wrapper->table;
    return &wrapper->tablePointer;
}

} // namespace quietbus
