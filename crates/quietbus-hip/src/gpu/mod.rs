//! Runs a [`Network`] on the GPU with one launch per hop.
#![allow(unsafe_code)] // Shares buffers with the GPU.

mod comgr;
mod hip;
mod library;

use std::fmt;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::network::{LAYER_WORDS, MAX_NEURONS, MAX_SLOTS, MAX_VALUES};
use crate::{DeviceInfo, Error, Network, NetworkState, MAX_DEADLINE};
use comgr::Compiler;
use hip::{DeviceBuffer, Hip, HostBuffer, Kernel, Stream};

const SOURCE: &str = include_str!("kernel.hip");
/// One work-item per neuron of the widest layer.
const GROUP: usize = MAX_NEURONS;

const WORD: usize = size_of::<u32>();
// The shared buffer: values for the GPU, values from the GPU, then the number
// of the last finished run.
const IN_AT: usize = 0;
const OUT_AT: usize = MAX_VALUES * WORD;
const DONE_AT: usize = 2 * MAX_VALUES * WORD;
const SHARED_LEN: usize = DONE_AT + WORD;

/// How long dropping a network waits for late work before leaking its memory.
/// Between two looks at the GPU. A run takes about a millisecond, so watching it
/// without a break would keep a CPU core busy.
const POLL: Duration = Duration::from_micros(100);
const DROP_PATIENCE: Duration = Duration::from_millis(500);

struct Driver {
    hip: Hip,
    compiler: Compiler,
    info: DeviceInfo,
}

fn driver() -> Result<&'static Driver, Error> {
    static DRIVER: OnceLock<Result<Driver, Error>> = OnceLock::new();
    DRIVER
        .get_or_init(|| {
            let hip = Hip::open()?;
            let compiler = Compiler::open()?;
            let (name, architecture) = hip.device_names()?;
            let info = DeviceInfo {
                name,
                architecture,
                runtime_version: hip.version()?,
                compiler_version: compiler.version(),
            };
            Ok(Driver {
                hip,
                compiler,
                info,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Describes the GPU. The first call starts the driver, which takes a while;
/// later calls return the same answer.
///
/// # Errors
/// Fails without a supported AMD GPU and driver.
pub fn detect() -> Result<DeviceInfo, Error> {
    driver().map(|driver| driver.info.clone())
}

/// Everything the GPU may be using.
struct Resources {
    stream: Stream,
    kernel: Kernel,
    /// Layer descriptions, then weights, on the graphics card.
    constants: DeviceBuffer,
    /// Source of the upload. Freed once the upload is done.
    staging: Option<HostBuffer>,
    shared: HostBuffer,
}

/// A network loaded on the GPU.
///
/// Waiting is always bounded, but nothing can interrupt a driver call that
/// hangs. The driver frees memory only once all work on the GPU is done, so while
/// one network hangs, creating or dropping another can hang too. That ends when
/// the hung network is dropped: from then on [`GpuNetwork::new`] fails with
/// [`Error::Stuck`] and dropped networks leak their memory.
pub struct GpuNetwork {
    network: Network,
    /// Leaked if the GPU never finishes with it.
    resources: ManuallyDrop<Resources>,
    /// Submitted work may still be using `resources`.
    in_flight: bool,
    ticket: u32,
}

impl fmt::Debug for GpuNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuNetwork")
            .field("in_flight", &self.in_flight)
            .finish_non_exhaustive()
    }
}

impl GpuNetwork {
    /// Compiles the kernel, uploads the weights and does one trial run. This
    /// selects the GPU as the calling thread's HIP device.
    ///
    /// # Errors
    /// Fails without a supported GPU, with [`Error::Stuck`] after an earlier
    /// network never finished, or when any of those steps does.
    pub fn new(network: &Network) -> Result<Self, Error> {
        if hip::is_stuck() {
            return Err(Error::Stuck);
        }
        let Driver {
            hip,
            compiler,
            info,
        } = driver()?;
        let options = [
            "-O3".to_owned(),
            // The driver has no HIP headers to include.
            "-nogpuinc".to_owned(),
            // Keeps results equal to the CPU version.
            "-ffp-contract=off".to_owned(),
            format!("-DGROUP={GROUP}"),
            format!("-DMAX_VALUES={MAX_VALUES}"),
            format!("-DMAX_SLOTS={MAX_SLOTS}"),
        ];
        hip.select_device()?;
        let code = compiler.compile(SOURCE, &info.architecture, &options)?;

        let layers = network.layer_words();
        let weights_at = layers.len() * WORD;
        let constants_len = weights_at + network.weights().len() * WORD;
        let mut staging = hip.host_buffer(constants_len)?;
        // SAFETY: the GPU does not know this buffer yet.
        unsafe {
            staging.write(0, &layers);
            staging.write(weights_at, network.weights());
        }
        let mut gpu = Self {
            network: network.clone(),
            resources: ManuallyDrop::new(Resources {
                stream: hip.stream()?,
                kernel: hip.kernel(code, c"run_network")?,
                constants: hip.device_buffer(constants_len)?,
                staging: Some(staging),
                shared: hip.host_buffer(SHARED_LEN)?,
            }),
            in_flight: false,
            ticket: 0,
        };
        gpu.upload()?;
        // The first launch is slow, so it must not count against a real hop.
        gpu.run(
            &mut network.new_state(),
            &vec![0.0; network.input_len()],
            &mut vec![0.0; network.output_len()],
            MAX_DEADLINE,
        )?;
        Ok(gpu)
    }

    /// Runs one hop and polls until it is done. Success means that it took no
    /// longer than `deadline`. A slow driver call can delay a failure past it.
    ///
    /// On any error `state` and `output` are unchanged, so the caller can run
    /// the same hop with [`Network::run_cpu`]. After a missed deadline, runs
    /// fail with [`Error::Busy`] until the GPU has finished the late one.
    ///
    /// # Errors
    /// [`Error::DeadlineMissed`], [`Error::Busy`], [`Error::Invalid`] for wrong
    /// lengths or a deadline above [`MAX_DEADLINE`], or a driver failure.
    pub fn run(
        &mut self,
        state: &mut NetworkState,
        input: &[f32],
        output: &mut [f32],
        deadline: Duration,
    ) -> Result<(), Error> {
        let start = Instant::now();
        self.network.check_run(state, input, output)?;
        if deadline > MAX_DEADLINE {
            return Err(Error::Invalid(format!(
                "a deadline of {deadline:?} is above {MAX_DEADLINE:?}"
            )));
        }
        if self.in_flight {
            if !self.resources.stream.is_idle()? {
                return Err(Error::Busy);
            }
            self.in_flight = false;
        }

        self.ticket = self.ticket.wrapping_add(1);
        self.submit(state, input)?;
        self.wait(start, deadline)?;

        let shared = &self.resources.shared;
        let mut done = [0];
        // SAFETY: `wait` saw the stream idle.
        unsafe { shared.read(DONE_AT, &mut done) };
        if done != [self.ticket] {
            return Err(Error::NoResult);
        }
        let inputs = input.len();
        state.values[..inputs].copy_from_slice(input);
        // SAFETY: as above.
        unsafe { shared.read(OUT_AT + inputs * WORD, &mut state.values[inputs..]) };
        self.network.copy_outputs(&state.values, output);
        Ok(())
    }

    /// Queues one run. The caller has checked that the stream is idle.
    fn submit(&mut self, state: &NetworkState, input: &[f32]) -> Result<(), Error> {
        let layer_words = self.network.layer_count() * LAYER_WORDS;
        let Resources {
            stream,
            kernel,
            constants,
            shared,
            ..
        } = &mut *self.resources;
        // SAFETY: the stream is idle.
        unsafe {
            shared.write(IN_AT, input);
            shared.write(IN_AT + input.len() * WORD, &state.values[input.len()..]);
        }
        let pointers = [
            constants.address(0),
            constants.address(layer_words * WORD),
            shared.address(IN_AT),
            shared.address(OUT_AT),
            shared.address(DONE_AT),
        ];
        let numbers = [
            self.network.layer_count() as u32,
            input.len() as u32,
            self.network.values_len() as u32,
            self.ticket,
        ];
        // Set first: a failed launch may still have queued something.
        self.in_flight = true;
        // SAFETY: the arguments follow `run_network` in kernel.hip. The network
        // was checked when it was built, so the kernel stays inside the
        // buffers. `Drop` keeps them until the stream is idle.
        unsafe { stream.launch(kernel, GROUP as u32, pointers, numbers) }
    }

    fn upload(&mut self) -> Result<(), Error> {
        self.in_flight = true;
        let resources = &mut *self.resources;
        if let Some(staging) = &resources.staging {
            // SAFETY: `Drop` keeps both buffers until the stream is idle, and
            // nothing writes to the staging buffer again.
            unsafe { resources.stream.upload(&resources.constants, staging) }?;
        }
        self.wait(Instant::now(), MAX_DEADLINE)?;
        self.resources.staging = None;
        Ok(())
    }

    fn wait(&mut self, start: Instant, deadline: Duration) -> Result<(), Error> {
        while !self.resources.stream.is_idle()? {
            if start.elapsed() >= deadline {
                return Err(Error::DeadlineMissed { deadline });
            }
            std::thread::sleep(POLL);
        }
        self.in_flight = false;
        // A single driver call can outlast the deadline.
        if start.elapsed() > deadline {
            return Err(Error::DeadlineMissed { deadline });
        }
        Ok(())
    }
}

impl Drop for GpuNetwork {
    fn drop(&mut self) {
        if self.in_flight {
            // Only `in_flight` matters here, not whether it was in time.
            let _ = self.wait(Instant::now(), DROP_PATIENCE);
        }
        if self.in_flight {
            // The GPU may still write to this memory, so it must stay.
            hip::set_stuck();
            return;
        }
        // SAFETY: nothing uses the field after this, and the GPU is done.
        unsafe { ManuallyDrop::drop(&mut self.resources) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rnnoise;
    use std::sync::atomic::Ordering;

    /// The flag lasts as long as the process, so this must stay the only test
    /// here that loads a network.
    #[test]
    fn a_stuck_network_turns_the_gpu_off() {
        let network = rnnoise::random_network(5).unwrap();
        if let Err(error) = detect() {
            let required = std::env::var_os("QUIETBUS_REQUIRE_GPU").is_some_and(|v| v == "1");
            let expected = matches!(error, Error::DriverMissing { .. } | Error::NoDevice);
            assert!(expected && !required, "no GPU to test: {error}");
            eprintln!("skipped: {error}");
            return;
        }
        let mut stuck = GpuNetwork::new(&network).unwrap();
        let other = GpuNetwork::new(&network).unwrap();
        let (input, mut output) = ([0.1; rnnoise::INPUTS], [0.0; rnnoise::OUTPUTS]);

        hip::PRETEND_BUSY.store(true, Ordering::SeqCst);
        let mut state = network.new_state();
        let late = stuck.run(&mut state, &input, &mut output, Duration::ZERO);
        assert!(matches!(late, Err(Error::DeadlineMissed { .. })));
        assert!(!hip::is_stuck());
        drop(stuck);
        hip::PRETEND_BUSY.store(false, Ordering::SeqCst);

        assert!(hip::is_stuck());
        assert_eq!(GpuNetwork::new(&network).err(), Some(Error::Stuck));
        // Still readable afterwards, so it was not freed.
        let shared = other.resources.shared.address(DONE_AT).cast::<u32>();
        drop(other);
        // SAFETY: a leaked buffer stays mapped, and its work is done.
        assert_eq!(unsafe { shared.read_volatile() }, 1);
    }
}
