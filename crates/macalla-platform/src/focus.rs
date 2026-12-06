// SPDX-License-Identifier: MIT
//! Where a paste goes on Windows when the window in front is not one a person
//! types into.
//!
//! Clicking the tray icon makes the taskbar the foreground window, and the
//! overlay's ✓ is a window that never takes the foreground (`overlay_windows`
//! in the desktop app). So a dictation started from the tray menu and
//! finished with ✓ pressed Ctrl+V into the taskbar, which ignores it: the log
//! said "pasted" and nothing arrived. Seen on Windows 10 on 2026-12-05. A Mac
//! does not have this problem: clicking the menu bar leaves the app in front.
//!
//! The rule here is pure so it is tested on every platform; the Windows glue
//! that watches the foreground and switches back lives in `watch`.

/// What can be learned about the window in front, as much as the rule needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Front<'a> {
    /// The window's class name.
    pub class: &'a str,
    /// It belongs to this process.
    pub own: bool,
    /// It is visible.
    pub visible: bool,
    /// It can take the foreground by a click: false for a window marked
    /// never to activate, such as Macalla's overlay.
    pub activatable: bool,
}

/// The taskbar on the main and any other display, and the tray's overflow
/// area on Windows 10 and 11.
fn is_taskbar_or_tray(class: &str) -> bool {
    matches!(
        class,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

/// Whether a paste should first return to the window the person was last in.
///
/// Yes when nothing is in front, when the taskbar or tray is, and when a
/// window of Macalla's own is that is hidden (the tray menu's owner window)
/// or never activates (the overlay, which ends up in front after a tray
/// click: seen on Windows 10 on 2026-12-06). No for everything else,
/// including Macalla's own Settings window, which a person may be dictating
/// into, and the desktop, which they chose.
pub(crate) fn should_return(front: Option<Front<'_>>) -> bool {
    match front {
        None => true,
        Some(f) => is_taskbar_or_tray(f.class) || (f.own && (!f.visible || !f.activatable)),
    }
}

/// Whether a window is worth remembering as the place to return to: not the
/// taskbar or tray, not hidden, and one that can take typing.
pub(crate) fn worth_remembering(front: Front<'_>) -> bool {
    front.visible && front.activatable && !is_taskbar_or_tray(front.class)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn front(class: &str, own: bool, visible: bool) -> Front<'_> {
        Front {
            class,
            own,
            visible,
            activatable: true,
        }
    }

    fn overlay() -> Front<'static> {
        Front {
            class: "Tauri Window",
            own: true,
            visible: true,
            activatable: false,
        }
    }

    #[test]
    fn a_paste_with_the_overlay_in_front_returns_to_the_last_window() {
        // Seen on Windows 10: tray menu, Start Dictation, ✓, and the
        // overlay was the window in front.
        assert!(should_return(Some(overlay())));
        // The overlay is never a place to come back to.
        assert!(!worth_remembering(overlay()));
    }

    #[test]
    fn a_paste_after_a_tray_click_returns_to_the_last_window() {
        // The case seen on Windows 10: tray menu, Start Dictation, ✓.
        assert!(should_return(Some(front("Shell_TrayWnd", false, true))));
        assert!(should_return(Some(front(
            "Shell_SecondaryTrayWnd",
            false,
            true
        ))));
        assert!(should_return(Some(front(
            "NotifyIconOverflowWindow",
            false,
            true
        ))));
        assert!(should_return(Some(front(
            "TopLevelWindowForOverflowXamlIsland",
            false,
            true
        ))));
        // The tray menu's hidden owner window, which is Macalla's own.
        assert!(should_return(Some(front("tray_icon_app", true, false))));
        // Nothing in front at all.
        assert!(should_return(None));
    }

    #[test]
    fn a_paste_into_a_window_a_person_chose_stays_there() {
        assert!(!should_return(Some(front("Notepad", false, true))));
        assert!(!should_return(Some(front(
            "Chrome_WidgetWin_1",
            false,
            true
        ))));
        // Macalla's own Settings window: a person may be dictating a
        // dictionary term into it.
        assert!(!should_return(Some(front(
            "Chrome_WidgetWin_1",
            true,
            true
        ))));
        // The desktop: chosen, even if nothing there takes text.
        assert!(!should_return(Some(front("Progman", false, true))));
    }

    #[test]
    fn only_a_visible_window_off_the_taskbar_is_remembered() {
        assert!(worth_remembering(front("Notepad", false, true)));
        assert!(worth_remembering(front("Chrome_WidgetWin_1", true, true)));
        assert!(!worth_remembering(front("Shell_TrayWnd", false, true)));
        assert!(!worth_remembering(front("tray_icon_app", true, false)));
    }
}
