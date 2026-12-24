#include "QuietbusDevice.hpp"

#include <aspl/Context.hpp>
#include <aspl/Driver.hpp>
#include <aspl/Plugin.hpp>

#include <CoreAudio/AudioServerPlugIn.h>

namespace {

std::shared_ptr<aspl::Driver> CreateDriver()
{
    const auto context = std::make_shared<aspl::Context>();
    aspl::PluginParameters params;
    params.Manufacturer = "Quietbus";
    const auto plugin = std::make_shared<aspl::Plugin>(context, params);
    plugin->AddDevice(quietbus::QuietbusDevice::Create(context));
    return std::make_shared<aspl::Driver>(context, plugin);
}

} // namespace

// Named in Info.plist. coreaudiod calls it once after loading the bundle.
extern "C" __attribute__((visibility("default"))) void* QuietbusDriverCreate(
    CFAllocatorRef, CFUUIDRef typeUUID)
{
    if (!CFEqual(typeUUID, kAudioServerPlugInTypeUUID)) {
        return nullptr;
    }
    static const std::shared_ptr<aspl::Driver> driver = CreateDriver();
    return driver->GetReference();
}
