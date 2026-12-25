use std::fmt;
use std::time::Duration;

/// Why a network could not be built or run.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// This crate can use a GPU only on 64-bit Windows.
    Unsupported,
    /// A driver library is missing. Expected without an AMD GPU.
    DriverMissing {
        /// File name of the library.
        library: &'static str,
        /// What the system reported.
        reason: String,
    },
    /// The driver library is there but lacks a function, so it is too old or
    /// damaged.
    FunctionMissing {
        /// File name of the library.
        library: &'static str,
        /// The function's exported name.
        function: String,
    },
    /// The driver works but offers no usable GPU.
    NoDevice,
    /// A HIP call failed.
    Hip {
        /// The function that failed.
        call: &'static str,
        /// HIP's error number.
        code: i32,
        /// HIP's description of it.
        message: String,
    },
    /// A call to the driver's compiler failed.
    Compiler {
        /// The step that failed.
        call: &'static str,
        /// Comgr's description of the failure.
        message: String,
        /// The compiler's own output. Can be empty.
        log: String,
    },
    /// The GPU did not finish in time. The caller's state is unchanged.
    DeadlineMissed {
        /// The time allowed.
        deadline: Duration,
    },
    /// The GPU is still working on a hop that missed its deadline.
    Busy,
    /// Work of an earlier network never finished. Using the GPU again could hang,
    /// so it stays off until the program restarts.
    Stuck,
    /// The GPU reported success without writing a result.
    NoResult,
    /// Sizes or values do not fit the network or this crate's limits.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "GPU compute needs 64-bit Windows"),
            Self::DriverMissing { library, reason } => write!(
                f,
                "cannot use {library} (an AMD GPU and a current driver are needed): {reason}"
            ),
            Self::FunctionMissing { library, function } => write!(
                f,
                "{library} has no function {function}; the AMD driver is too old or damaged"
            ),
            Self::NoDevice => write!(f, "the AMD driver found no usable GPU"),
            Self::Hip {
                call,
                code,
                message,
            } => write!(f, "{call} failed with HIP error {code}: {message}"),
            Self::Compiler { call, message, log } => {
                write!(f, "{call} failed in the GPU compiler: {message}")?;
                if log.is_empty() {
                    Ok(())
                } else {
                    write!(f, "\n{log}")
                }
            }
            Self::DeadlineMissed { deadline } => {
                write!(f, "the GPU did not finish within {deadline:?}")
            }
            Self::Busy => write!(f, "the GPU is still busy with an earlier late hop"),
            Self::Stuck => write!(
                f,
                "the GPU never finished earlier work; restart Quietbus to use it again"
            ),
            Self::NoResult => write!(f, "the GPU reported success but wrote no result"),
            Self::Invalid(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for Error {}
