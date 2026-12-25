//! Runs code in a device's audio callback.
//!
//! This uses the device directly instead of an audio unit, which would add its
//! own buffering and format conversion.
#![allow(unsafe_code)] // Core Audio is a C interface.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::NonNull;

use objc2_core_audio::{
    kAudioDevicePropertyIOProcStreamUsage, kAudioDevicePropertyStreams, AudioDeviceCreateIOProcID,
    AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop,
    AudioObjectID, AudioObjectSetPropertyData,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use quietbus_core::platform::{Direction, PlatformError};

use crate::{devices, hal};

/// The buffers of one callback, one for each of the device's streams.
pub struct Buffers<'a> {
    list: NonNull<AudioBufferList>,
    lifetime: PhantomData<&'a mut [f32]>,
}

impl Buffers<'_> {
    /// # Safety
    /// `list` and the `f32` audio it points to must be valid and unshared for
    /// the lifetime of the result.
    pub unsafe fn new(list: NonNull<AudioBufferList>) -> Self {
        Self {
            list,
            lifetime: PhantomData,
        }
    }

    fn raw(&self) -> &[AudioBuffer] {
        // SAFETY: `new` requires a valid list, which holds as many buffers as
        // it says. Going through the raw pointer covers those after the first.
        unsafe {
            let list = self.list.as_ptr();
            let first = (&raw const (*list).mBuffers).cast::<AudioBuffer>();
            std::slice::from_raw_parts(first, (*list).mNumberBuffers as usize)
        }
    }

    /// Channels and interleaved samples of each stream. A stream that is
    /// switched off has channels but no samples.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &[f32])> {
        self.raw().iter().map(|buffer| {
            let channels = buffer.mNumberChannels as usize;
            match samples(buffer) {
                // SAFETY: `new` requires valid, unshared samples.
                Some((data, len)) => (channels, unsafe {
                    std::slice::from_raw_parts(data.as_ptr(), len)
                }),
                None => (channels, &[][..]),
            }
        })
    }

    /// Like [`Self::iter`], for writing.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut [f32])> {
        self.raw().iter().map(|buffer| {
            let channels = buffer.mNumberChannels as usize;
            match samples(buffer) {
                // SAFETY: as in `iter`; each stream has its own memory, and
                // `&mut self` rules out other views.
                Some((data, len)) => (channels, unsafe {
                    std::slice::from_raw_parts_mut(data.as_ptr(), len)
                }),
                None => (channels, &mut [][..]),
            }
        })
    }
}

fn samples(buffer: &AudioBuffer) -> Option<(NonNull<f32>, usize)> {
    let data = NonNull::new(buffer.mData.cast::<f32>()).filter(|p| p.is_aligned())?;
    Some((data, buffer.mDataByteSize as usize / size_of::<f32>()))
}

/// Code that runs on the audio thread. It must follow the rules of
/// [`BlockProcessor::process`](quietbus_core::processor::BlockProcessor::process).
pub trait IoCallback: Send + 'static {
    /// `time` is the device's sample position of the block, when it has one.
    fn call(&mut self, buffers: Buffers<'_>, time: Option<f64>);
}

/// A running callback on one direction of a device. Dropping it stops it.
pub struct IoProc<C: IoCallback> {
    device: AudioObjectID,
    id: AudioDeviceIOProcID,
    context: NonNull<Context<C>>,
}

struct Context<C> {
    direction: Direction,
    callback: C,
}

// SAFETY: the context is `Send`, and only the audio thread touches it while the
// callback runs. Core Audio's functions may be called from any thread.
unsafe impl<C: IoCallback> Send for IoProc<C> {}

impl<C: IoCallback> IoProc<C> {
    pub fn start(
        device: AudioObjectID,
        direction: Direction,
        callback: C,
    ) -> Result<Self, PlatformError> {
        let context = NonNull::from(Box::leak(Box::new(Context {
            direction,
            callback,
        })));
        let mut proc = Self {
            device,
            id: None,
            context,
        };
        // SAFETY: the context lives until `drop` has destroyed the callback.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                device,
                Some(trampoline::<C>),
                context.as_ptr().cast(),
                NonNull::from(&mut proc.id),
            )
        };
        hal::check(status, "opening the device")?;
        proc.ignore_streams(match direction {
            Direction::Input => Direction::Output,
            Direction::Output => Direction::Input,
        });
        // SAFETY: the id was just created for this device.
        hal::check(
            unsafe { AudioDeviceStart(device, proc.id) },
            "starting the device",
        )?;
        Ok(proc)
    }

    /// Asks the device not to run a direction we do not use. Failure costs a
    /// little CPU and nothing else, so it is not reported.
    fn ignore_streams(&self, direction: Direction) {
        let scope = devices::scope(direction);
        let streams = hal::scoped(kAudioDevicePropertyStreams, scope);
        let count = hal::size(self.device, streams).unwrap_or(0) / size_of::<AudioObjectID>();
        let Some(id) = self.id.filter(|_| count > 0) else {
            return;
        };
        // An `AudioHardwareIOProcStreamUsage`: the callback, the number of
        // streams, then a zero for each one to switch it off.
        let bytes = size_of::<usize>() + size_of::<u32>() * (1 + count);
        let mut usage = vec![0_u64; bytes.div_ceil(8)];
        usage[0] = id as usize as u64;
        usage[1] = count as u64;
        let address = hal::scoped(kAudioDevicePropertyIOProcStreamUsage, scope);
        // SAFETY: `usage` holds `bytes` bytes in the layout described above.
        unsafe {
            AudioObjectSetPropertyData(
                self.device,
                NonNull::from(&address),
                0,
                std::ptr::null(),
                bytes as u32,
                NonNull::from(usage.as_mut_slice()).cast(),
            );
        }
    }
}

impl<C: IoCallback> Drop for IoProc<C> {
    fn drop(&mut self) {
        if self.id.is_some() {
            // SAFETY: the id belongs to this device. Off the audio thread, both
            // calls return after the last callback has finished.
            let status = unsafe {
                AudioDeviceStop(self.device, self.id);
                AudioDeviceDestroyIOProcID(self.device, self.id)
            };
            if status != 0 {
                // The device is gone and cannot say whether a callback is still
                // running. Losing the memory is safer than freeing it.
                return;
            }
        }
        // SAFETY: it came from `Box::leak`, and no callback can use it now.
        drop(unsafe { Box::from_raw(self.context.as_ptr()) });
    }
}

unsafe extern "C-unwind" fn trampoline<C: IoCallback>(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    output_time: NonNull<AudioTimeStamp>,
    context: *mut c_void,
) -> i32 {
    flush_denormals();
    // SAFETY: `IoProc` keeps the context alive while callbacks run, and Core
    // Audio never runs one callback twice at the same time.
    let context = unsafe { &mut *context.cast::<Context<C>>() };
    let (list, time) = match context.direction {
        Direction::Input => (input, input_time),
        Direction::Output => (output, output_time),
    };
    // SAFETY: Core Audio passes valid pointers for the length of the call.
    let (buffers, time) = unsafe { (Buffers::new(list), time.as_ref()) };
    let valid = time.mFlags.contains(AudioTimeStampFlags::SampleTimeValid);
    context
        .callback
        .call(buffers, valid.then_some(time.mSampleTime));
    0
}

/// Makes this thread round tiny numbers to zero, so silence costs no more than
/// sound.
#[inline]
pub fn flush_denormals() {
    #[cfg(target_arch = "aarch64")]
    {
        const FLUSH_TO_ZERO: u64 = 1 << 24;
        let mut control: u64;
        // SAFETY: reads this thread's floating-point control register.
        unsafe { std::arch::asm!("mrs {}, fpcr", out(reg) control, options(nomem, nostack)) };
        if control & FLUSH_TO_ZERO == 0 {
            control |= FLUSH_TO_ZERO;
            // SAFETY: only changes how this thread rounds tiny results. No
            // code here depends on them.
            unsafe { std::arch::asm!("msr fpcr, {}", in(reg) control, options(nomem, nostack)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn tiny_results_become_zero() {
        std::thread::spawn(|| {
            let halve = |x: f32| std::hint::black_box(x) * std::hint::black_box(0.5);
            assert!(halve(f32::MIN_POSITIVE) > 0.0);
            flush_denormals();
            assert!(halve(f32::MIN_POSITIVE) == 0.0);
        })
        .join()
        .unwrap();
    }
}
