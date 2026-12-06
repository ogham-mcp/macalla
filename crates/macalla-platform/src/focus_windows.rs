// SPDX-License-Identifier: MIT
//! The Windows glue for `focus`: remember the last window a person was in,
//! and switch back to it before a paste when the taskbar or tray is in front.
//!
//! The foreground is followed with a WinEvent hook on a thread of its own,
//! not on the keyboard hook's thread, which must stay quick (`hook.rs`). The
//! callback stores one window handle and returns.

use crate::focus::{should_return, worth_remembering, Front};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, SetForegroundWindow, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, MSG,
    WINEVENT_OUTOFCONTEXT, WS_EX_NOACTIVATE,
};

/// The last window worth returning to, as an `HWND` value, or 0.
static LAST: AtomicIsize = AtomicIsize::new(0);
static STARTED: Once = Once::new();

/// How long to wait for the window switched back to to be in front before the
/// paste goes anyway.
const SETTLE: Duration = Duration::from_millis(300);

/// Start following the foreground. Called when the shortcut listener starts;
/// a second call does nothing.
pub(crate) fn watch() {
    STARTED.call_once(|| {
        remember(foreground());
        let spawned = std::thread::Builder::new()
            .name("macalla-focus".into())
            .spawn(|| {
                // SAFETY: no module (an out-of-context hook), a plain
                // function that lives as long as the process, every process
                // and thread. Events arrive through this thread's message
                // loop below.
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        std::ptr::null_mut(),
                        Some(on_foreground),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                };
                if hook.is_null() {
                    tracing::warn!("could not follow the window in front; a paste after a tray click may go nowhere");
                    return;
                }
                // SAFETY: MSG is plain data and GetMessageW fills it in.
                let mut message: MSG = unsafe { std::mem::zeroed() };
                // SAFETY: a valid pointer to a MSG, no window filter.
                while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {}
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "could not start following the window in front");
        }
    });
}

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    remember(hwnd);
}

fn foreground() -> HWND {
    // SAFETY: takes nothing, returns a handle or null.
    unsafe { GetForegroundWindow() }
}

fn remember(hwnd: HWND) {
    if !hwnd.is_null() && with_front(hwnd, worth_remembering) {
        LAST.store(hwnd as isize, Ordering::Relaxed);
    }
}

/// Ask `rule` about `hwnd`.
fn with_front<T>(hwnd: HWND, rule: impl FnOnce(Front<'_>) -> T) -> T {
    let mut buf = [0u16; 128];
    // SAFETY: a valid buffer and its length; returns the characters written.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let class = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    let mut pid = 0u32;
    // SAFETY: a valid pointer for the process id.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // SAFETY: takes nothing.
    let own = pid == unsafe { GetCurrentProcessId() };
    // SAFETY: takes a window handle by value and reads only.
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    // SAFETY: takes a window handle by value and reads only.
    let extended = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    rule(Front {
        class: &class,
        own,
        visible,
        activatable: extended & WS_EX_NOACTIVATE == 0,
    })
}

/// Before a paste: if the taskbar, the tray or a hidden window of Macalla's
/// own is in front, switch back to the last window the person was in, and
/// wait briefly for it to take the foreground.
pub(crate) fn return_to_last_window() {
    let front = foreground();
    let back = if front.is_null() {
        should_return(None)
    } else {
        with_front(front, |f| should_return(Some(f)))
    };
    if !back {
        // Which window is in front when the paste stays where it is: the
        // tray case is decided by this window's class.
        with_front(front, |f| {
            tracing::info!(
                class = f.class,
                own = f.own,
                visible = f.visible,
                activatable = f.activatable,
                last_known = LAST.load(Ordering::Relaxed) != 0,
                "pasting into the window in front"
            );
        });
        return;
    }
    let last = LAST.load(Ordering::Relaxed) as HWND;
    // SAFETY: IsWindow accepts any value and says whether it is a window.
    if last.is_null() || unsafe { IsWindow(last) } == 0 {
        tracing::info!("the taskbar is in front and no earlier window is known; pasting anyway");
        return;
    }
    // SAFETY: a window handle that IsWindow just accepted. Windows allows the
    // switch because this process received the last input: the tray menu
    // click, or the click on the overlay.
    let switched = unsafe { SetForegroundWindow(last) } != 0;
    let start = Instant::now();
    while foreground() != last && start.elapsed() < SETTLE {
        std::thread::sleep(Duration::from_millis(10));
    }
    let arrived = foreground() == last;
    tracing::info!(
        switched,
        arrived,
        wait_ms = start.elapsed().as_millis() as u64,
        "returned to the last window before pasting"
    );
}
