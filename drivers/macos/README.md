# Quietbus Mic driver

Adds a virtual device called **Quietbus Mic** to macOS. Quietbus plays into its
output side; Zoom, Discord or a game records from its input side. The driver
only copies audio. All effects run in the app.

| Property | Value |
|---|---|
| Device UID | `QuietbusMic_UID` |
| Sample rates | 44.1 and 48 kHz (starts at 48) |
| Format | 32-bit float, mono or stereo (starts at stereo) |
| Latency and safety offset reported | 0 frames |
| Requires | macOS 14.4 on Apple silicon |

## Build and install

You need Xcode's command line tools and CMake 3.28 or later.

```bash
drivers/macos/scripts/build.sh      # build, test and sign; changes nothing else
drivers/macos/scripts/install.sh    # asks first, then uses sudo
drivers/macos/scripts/uninstall.sh  # moves the driver aside, deletes nothing
```

Installing and uninstalling restart Core Audio, which interrupts all sound.

The build is signed ad hoc, for the Mac that built it. **Unconfirmed:** we have
not yet checked that current macOS loads an ad-hoc signed audio driver. Giving
the driver to other people needs a Developer ID signature and notarisation.

## How it works

- `LoopbackRing` stores each frame under its device time. A frame written for
  time T is read at time T, so the driver adds no delay. The total delay is the
  buffers of the app that plays and the app that records. Frames nobody wrote
  read as silence.
- `DeviceClock` gives both sides one clock, calculated from the start time.
- `QuietbusDevice` connects them to Core Audio through
  [libASPL](https://github.com/gavv/libASPL).
- `DriverInterface` is the function table Core Audio calls. Real-time calls go
  straight to `QuietbusDevice`; the rest go to libASPL. libASPL takes mutexes
  even to look up the device, so real-time calls must not pass through it.

The driver writes nothing to the system log. To see every call while debugging,
run `cmake -S . -B build -DQUIETBUS_TRACE=ON` in `drivers/macos` and rebuild. The
bundle test then fails its log check on purpose. Never install or ship that build.

## Things the app must know

- **Both sides share one format.** If a recording app switches the device to
  mono, the output side becomes mono too. Listen for format changes.
- **Fill both channels in stereo.** The driver does not copy left to right.
- **The output side cannot be the Mac's default output.** Otherwise every sound
  on the Mac would go into the call. Open the device by its UID.
- **The device has its own clock**, based on the Mac's host clock. It will drift
  against an audio interface, so the app has to resample between them.
- **Any app can record from it,** once the user has given that app microphone
  access.

## Tests

`build.sh` runs them. They cover the ring and clock, then load the finished
bundle the way Core Audio does and drive it with a stand-in host. That part also
checks that the real-time calls neither allocate nor lock, and that format
changes from two threads do not deadlock. The tests do not install anything or
use a real device.
