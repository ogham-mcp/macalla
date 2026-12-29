// SPDX-License-Identifier: MIT
//! Showing and hiding the overlay on Windows without taking focus.
//!
//! Tauri's `show()` reaches tao, whose every show after the first is a plain
//! `ShowWindow(SW_SHOW)`. That activates the window whenever Macalla already
//! owns the foreground, so with Macalla's own window in front the overlay took
//! focus. The overlay is a WebView2 window, and while one of those has focus
//! Windows calls no low-level keyboard hook in this process, so the release of
//! the shortcut was never heard and the dictation ran on. The window's
//! `focusable: false` (`WS_EX_NOACTIVATE`) only stops a click from activating
//! it, not a show.
//!
//! So on Windows the overlay is shown and hidden here, through Win32, and never
//! through tao: showing it here and hiding it through tao would leave tao
//! thinking it was still hidden, and its hide would do nothing. The web view
//! inside stays visible throughout, so nothing else needs telling. The show
//! asks for the frame to be worked out again (`SWP_FRAMECHANGED`), as tao's own
//! show does: tao takes the title bar off an undecorated window only when
//! Windows asks it for the frame, and without that the overlay appeared with a
//! title bar and a close button.
//!
//! Both calls are posted to the main thread, the window's own, rather than
//! made from the dictation thread, which must never wait on the main thread
//! (see `dictation.rs` on quitting). Posted after `set_position`, which goes
//! the same way, so the overlay appears where it was placed.

//!
//! The meeting pill is shown and hidden the same way, and its focus is
//! handled here too, as the few Win32 calls `pill_focus` decides on: its
//! window's `WS_EX_NOACTIVATE`, which window has the foreground, and giving
//! the foreground back. These take and return a window handle as a number
//! (`pill_focus::Handle`), which is never a pointer to anything here.

use crate::pill_focus::Handle;
use tauri::{WebviewWindow, Wry};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, IsWindow, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WS_EX_NOACTIVATE,
};

/// Show `overlay` on top of everything, leaving focus where it is.
pub(crate) fn show(overlay: &WebviewWindow<Wry>) {
    let window = overlay.clone();
    let _ = overlay.run_on_main_thread(move || {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        // SAFETY: the overlay's own window handle, on its own thread; no
        // pointer is passed.
        unsafe {
            SetWindowPos(
                hwnd.0 as _,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            )
        };
    });
}

/// Hide `overlay`.
pub(crate) fn hide(overlay: &WebviewWindow<Wry>) {
    let window = overlay.clone();
    let _ = overlay.run_on_main_thread(move || {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        // SAFETY: as in `show`.
        unsafe { ShowWindow(hwnd.0 as _, SW_HIDE) };
    });
}

/// `window`'s handle, as a number.
pub(crate) fn handle(window: &WebviewWindow<Wry>) -> Option<Handle> {
    window.hwnd().ok().map(|hwnd| hwnd.0 as Handle)
}

/// The window that has the foreground, if any.
pub(crate) fn foreground() -> Option<Handle> {
    // SAFETY: takes nothing; a null handle is no window.
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_null()).then_some(hwnd as Handle)
}

/// Whether `window` is still a window.
pub(crate) fn exists(window: Handle) -> bool {
    // SAFETY: IsWindow takes any handle, a stale one included, and only
    // says whether it names a window.
    unsafe { IsWindow(window as HWND) != 0 }
}

/// Give the foreground to `window`, and say whether Windows did. Windows
/// allows it only while this process has the foreground or had the last
/// input, so call it before the pill gives that up. A plain
/// `SetForegroundWindow`: tao's way past a refusal (a synthetic Alt press,
/// `force_window_active`) is not copied, since a key Macalla sends itself
/// would reach its own shortcut hook.
pub(crate) fn bring_forward(window: Handle) -> bool {
    // SAFETY: the pill's own handle, or one `exists` has just checked; no
    // pointer is passed, and a stale handle is refused, not dereferenced.
    unsafe { SetForegroundWindow(window as HWND) != 0 }
}

/// Set or clear `WS_EX_NOACTIVATE` on `window`, Macalla's own, leaving its
/// other extended styles as they are. Read when the window is next clicked
/// or shown, so the show after it needs nothing more.
pub(crate) fn set_no_activate(window: Handle, on: bool) {
    let hwnd = window as HWND;
    // SAFETY: Macalla's own window's handle, on its own thread; the style
    // is a number, and no pointer is passed.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_NOACTIVATE as isize;
        let next = if on { style | flag } else { style & !flag };
        if next != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        }
    }
}
