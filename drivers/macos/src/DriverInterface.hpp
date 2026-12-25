// The table of functions that Core Audio calls.
#pragma once

#include "QuietbusDevice.hpp"

#include <CoreAudio/AudioServerPlugIn.h>

#include <memory>

namespace quietbus {

// Wraps libASPL's table. Real-time calls go straight to the device, because
// libASPL finds the device by locking mutexes. Everything else is passed on.
// Call once. `libasplDriver` must stay valid for the life of the process.
AudioServerPlugInDriverRef MakeDriverInterface(
    AudioServerPlugInDriverRef libasplDriver, std::shared_ptr<QuietbusDevice> device);

} // namespace quietbus
