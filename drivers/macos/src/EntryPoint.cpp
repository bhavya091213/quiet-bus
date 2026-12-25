#include "DriverInterface.hpp"
#include "QuietbusDevice.hpp"

#include <aspl/Context.hpp>
#include <aspl/Driver.hpp>
#include <aspl/Plugin.hpp>
#include <aspl/Tracer.hpp>

#include <CoreAudio/AudioServerPlugIn.h>

namespace {

// libASPL would otherwise write to the system log on every property query.
#ifdef QUIETBUS_TRACE
constexpr auto kTraceMode = aspl::Tracer::Mode::Syslog;
#else
constexpr auto kTraceMode = aspl::Tracer::Mode::Noop;
#endif

AudioServerPlugInDriverRef CreateDriver()
{
    const auto context =
        std::make_shared<aspl::Context>(std::make_shared<aspl::Tracer>(kTraceMode));
    aspl::PluginParameters params;
    params.Manufacturer = "Quietbus";
    const auto plugin = std::make_shared<aspl::Plugin>(context, params);
    const auto device = quietbus::QuietbusDevice::Create(context);
    plugin->AddDevice(device);
    // Never freed: audio threads may still call it while the process exits.
    auto* driver = new aspl::Driver(context, plugin);
    return quietbus::MakeDriverInterface(driver->GetReference(), device);
}

} // namespace

// Named in Info.plist. coreaudiod calls it once after loading the bundle.
extern "C" __attribute__((visibility("default"))) void* QuietbusDriverCreate(
    CFAllocatorRef, CFUUIDRef typeUUID)
{
    if (!CFEqual(typeUUID, kAudioServerPlugInTypeUUID)) {
        return nullptr;
    }
    static const AudioServerPlugInDriverRef driver = CreateDriver();
    return driver;
}
