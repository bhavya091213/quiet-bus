//! Microphone permission, as far as a desktop app can see it.
//!
//! Windows has one switch for all desktop apps and shows them no prompt. The
//! final word comes from opening the microphone, which fails when it is refused.
#![allow(unsafe_code)]

use std::thread;

use quietbus_core::platform::{MicPermission, PlatformError};
use windows::core::w;
use windows::Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceClass};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::threads::Com;

/// ShellExecuteW returns a number above this when it worked.
const SHELL_ERROR_LIMIT: usize = 32;

pub(crate) fn permission() -> MicPermission {
    let status = DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::AudioCapture)
        .and_then(|access| access.CurrentStatus());
    match status {
        Ok(DeviceAccessStatus::Allowed) => MicPermission::Granted,
        Ok(DeviceAccessStatus::DeniedByUser | DeviceAccessStatus::DeniedBySystem) => {
            MicPermission::Denied
        }
        // "Unspecified" does not say whether anyone was asked.
        _ => MicPermission::Unknown,
    }
}

/// Opens the microphone page in Windows Settings, unless access is allowed.
pub(crate) fn request_permission() -> Result<(), PlatformError> {
    if permission() == MicPermission::Granted {
        return Ok(());
    }
    // The shell wants a single-threaded apartment, and the caller's thread may
    // already have joined the other kind.
    thread::Builder::new()
        .name("quietbus-settings".into())
        .spawn(open_settings)
        .map_err(|e| PlatformError::Os(format!("opening Windows Settings: {e}")))?
        .join()
        .unwrap_or_else(|_| Err(PlatformError::Os("opening Windows Settings failed".into())))
}

fn open_settings() -> Result<(), PlatformError> {
    let _com = Com::join(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)?;
    let page = w!("ms-settings:privacy-microphone");
    // SAFETY: both strings are static, and the other arguments may be empty.
    let result = unsafe { ShellExecuteW(None, w!("open"), page, None, None, SW_SHOWNORMAL) };
    let code = result.0 as usize;
    if code > SHELL_ERROR_LIMIT {
        Ok(())
    } else {
        Err(PlatformError::Os(format!(
            "Windows Settings did not open (code {code})"
        )))
    }
}
