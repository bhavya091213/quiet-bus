//! Reads audio sessions, the units in which Windows mixes app audio.

#![allow(unsafe_code)]

use windows::core::{Interface, Result};
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice,
};
use windows::Win32::System::Com::CLSCTX_ALL;

pub(crate) fn manager(device: &IMMDevice) -> Result<IAudioSessionManager2> {
    // SAFETY: a plain call on a live COM object, without activation parameters.
    unsafe { device.Activate(CLSCTX_ALL, None) }
}

/// Every session the manager knows. Calling it also switches on the manager's
/// notifications, which Windows holds back until the count has been read.
pub(crate) fn all(manager: &IAudioSessionManager2) -> Result<Vec<IAudioSessionControl2>> {
    // SAFETY: plain calls on live COM objects.
    let (list, count) = unsafe {
        let list = manager.GetSessionEnumerator()?;
        let count = list.GetCount()?;
        (list, count)
    };
    Ok((0..count)
        // SAFETY: the index is below the list's fixed count.
        .filter_map(|index| unsafe { list.GetSession(index) }.ok()?.cast().ok())
        .collect())
}

/// False once the app has closed the session or its device is gone.
pub(crate) fn is_alive(session: &IAudioSessionControl2) -> bool {
    // SAFETY: a plain call on a live COM object.
    unsafe { session.GetState() }.is_ok_and(|state| state != AudioSessionStateExpired)
}

/// The process behind a live session and whether it is playing. `None` for
/// system sounds and for sessions that have ended.
pub(crate) fn process(session: &IAudioSessionControl2) -> Option<(u32, bool)> {
    // SAFETY: plain calls on a live COM object.
    unsafe {
        let state = session.GetState().ok()?;
        if state == AudioSessionStateExpired || session.IsSystemSoundsSession() == S_OK {
            return None;
        }
        // For a session shared by several processes this is its creator.
        let pid = session.GetProcessId().ok()?;
        (pid != 0).then_some((pid, state == AudioSessionStateActive))
    }
}
