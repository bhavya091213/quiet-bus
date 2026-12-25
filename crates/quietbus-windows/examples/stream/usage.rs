//! Counts this process's handles and threads, to find leaks.
#![cfg_attr(windows, allow(unsafe_code))]

#[cfg(windows)]
pub fn describe() -> String {
    match (windows_only::handles(), windows_only::threads()) {
        (Ok(handles), Ok(threads)) => format!("{handles} handles, {threads} threads"),
        (Err(error), _) | (_, Err(error)) => format!("unknown: {error}"),
    }
}

#[cfg(not(windows))]
pub fn describe() -> String {
    "unknown".into()
}

#[cfg(windows)]
mod windows_only {
    use windows::core::{Owned, Result};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

    pub fn handles() -> Result<u32> {
        let mut count = 0;
        // SAFETY: the pseudo handle always means this process, and `count` is
        // valid for the call.
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &raw mut count)? };
        Ok(count)
    }

    pub fn threads() -> Result<usize> {
        // SAFETY: the returned handle is valid and owned only by `Owned`.
        let snapshot = unsafe { Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut count = 0;
        // SAFETY: the snapshot is open and `entry` has its size set. The same
        // holds for every later call.
        let mut more = unsafe { Thread32First(*snapshot, &raw mut entry) };
        while more.is_ok() {
            count += usize::from(entry.th32OwnerProcessID == std::process::id());
            // SAFETY: as above.
            more = unsafe { Thread32Next(*snapshot, &raw mut entry) };
        }
        Ok(count)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn this_process_has_handles_and_threads() {
            assert!(handles().unwrap() > 0);
            assert!(threads().unwrap() > 0);
        }
    }
}
