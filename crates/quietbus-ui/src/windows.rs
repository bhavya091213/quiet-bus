//! Finds out whether other windows hide ours, which Windows never reports.

use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT};

/// Points looked at along each side of the window.
const POINTS: i32 = 5;

/// True when none of a grid of points in the window can be seen.
///
/// A sliver between two points can be missed; the meters then rest until more
/// of the window shows. Click-through overlays do not count as cover.
pub fn is_covered(window: &slint::Window) -> bool {
    let covered = window.with_winit_window(|window| {
        let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else {
            return false;
        };
        let Ok(corner) = window.inner_position() else {
            return false;
        };
        let size = window.inner_size().cast::<i32>();
        let along = |start: i32, length: i32, step: i32| {
            start + length.saturating_mul(2 * step + 1) / (2 * POINTS)
        };
        let ours = handle.hwnd.get() as HWND;
        !(0..POINTS * POINTS).any(|n| {
            let x = along(corner.x, size.width, n % POINTS);
            let y = along(corner.y, size.height, n / POINTS);
            top_window_at(POINT { x, y }) == ours
        })
    });
    covered.unwrap_or(false)
}

#[allow(unsafe_code)]
fn top_window_at(point: POINT) -> HWND {
    // SAFETY: both calls take plain values and accept any of them. A null or
    // already closed window makes `GetAncestor` return null.
    unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) }
}
