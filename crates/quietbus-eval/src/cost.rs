//! CPU use of this whole process, so work on a model's own thread counts too.

/// CPU spent between two readings. `None` where the system does not tell.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    /// Time on a core. Varies with clock speed and core type.
    pub cpu_seconds: Option<f64>,
    /// Instructions retired. Hardly affected by other programs.
    pub instructions: Option<u64>,
}

impl Cost {
    /// What is left without `times` times `other`, but never below zero.
    pub(crate) fn without(self, other: Self, times: f64) -> Self {
        Self {
            cpu_seconds: self
                .cpu_seconds
                .zip(other.cpu_seconds)
                .map(|(all, part)| (all - part * times).max(0.0)),
            instructions: self
                .instructions
                .zip(other.instructions)
                .map(|(all, part)| all.saturating_sub((part as f64 * times) as u64)),
        }
    }
}

/// Reads the counters when created.
#[derive(Clone, Copy, Debug)]
pub struct Meter(Cost);

impl Meter {
    /// Starts measuring.
    #[must_use]
    pub fn start() -> Self {
        Self(read())
    }

    /// CPU spent since [`Meter::start`].
    #[must_use]
    pub fn stop(self) -> Cost {
        let now = read();
        Cost {
            cpu_seconds: now.cpu_seconds.zip(self.0.cpu_seconds).map(|(b, a)| b - a),
            instructions: now
                .instructions
                .zip(self.0.instructions)
                .map(|(b, a)| b.saturating_sub(a)),
        }
    }
}

fn read() -> Cost {
    Cost {
        cpu_seconds: system::cpu_seconds(),
        instructions: system::instructions(),
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod system {
    use std::mem::MaybeUninit;

    pub(super) fn cpu_seconds() -> Option<f64> {
        let mut usage = MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: `usage` is valid for writes of one `rusage`, which is all
        // this call writes.
        let status = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
        if status != 0 {
            return None;
        }
        // SAFETY: the call succeeded, so it filled the whole structure.
        let usage = unsafe { usage.assume_init() };
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 * 1.0e-6;
        Some(seconds(usage.ru_utime) + seconds(usage.ru_stime))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn instructions() -> Option<u64> {
        let mut usage = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: flavour V4 writes one `rusage_info_v4`, and `usage` is valid
        // for exactly that. The odd pointer type is how the C header declares it.
        let status = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                usage.as_mut_ptr().cast::<libc::rusage_info_t>(),
            )
        };
        // SAFETY: the structure holds only integers, so zeroes are valid too.
        let usage = unsafe { usage.assume_init() };
        (status == 0 && usage.ri_instructions > 0).then_some(usage.ri_instructions)
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn instructions() -> Option<u64> {
        None
    }
}

#[cfg(not(unix))]
mod system {
    pub(super) fn cpu_seconds() -> Option<f64> {
        None
    }

    pub(super) fn instructions() -> Option<u64> {
        None
    }
}
