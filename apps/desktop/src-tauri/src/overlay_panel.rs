// SPDX-License-Identifier: MIT
//! The overlay in a native non-activating panel, so a click on its cancel
//! button leaves keyboard focus in the app the person was typing in.
//!
//! The panel itself, moving the web view into it and the fallback when that
//! cannot be done are `native_panel`'s, shared with the meeting pill; the
//! overlay's panel never becomes the key window
//! (`native_panel::may_become_key`). What is the overlay's own is here:
//! where it goes, bottom-centre on the screen with the menu bar, and
//! showing it.
//!
//! If the web view could not be moved, [`in_panel`] says no and the overlay
//! stays Tauri's window, shown with [`show_window`]: the cancel button still
//! works, but a click on it activates Macalla.
//!
//! `worksWhenModal` stays NO, so while a window of Macalla's runs modally
//! the cancel button takes no clicks; the tray's Cancel Dictation is there
//! for that case.

use crate::native_panel::{self, Kind};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSPanel, NSScreen};
use tauri::{AppHandle, WebviewWindow, Wry};

/// Whether the overlay is shown and hidden through [`show`] and [`hide`]
/// rather than through Tauri's window.
pub(crate) fn in_panel() -> bool {
    native_panel::in_panel(Kind::Overlay)
}

/// Move the overlay's web view into a non-activating panel. Call once, on
/// the main thread, after the overlay window exists and before it is first
/// shown.
pub(crate) fn install(overlay: &WebviewWindow<Wry>) {
    native_panel::install(Kind::Overlay, overlay);
}

/// The bottom-left corner, in AppKit's screen coordinates (origin at the
/// bottom left, in points), of a panel `width` wide, centred along the
/// bottom of a screen whose frame starts at `(screen_x, screen_y)` and is
/// `screen_width` wide, `bottom_margin` above its bottom edge.
fn bottom_centre(
    (screen_x, screen_y, screen_width): (f64, f64, f64),
    width: f64,
    bottom_margin: f64,
) -> (f64, f64) {
    (
        screen_x + (screen_width - width) / 2.0,
        screen_y + bottom_margin,
    )
}

/// Place the panel, `width` by `height`, at the bottom centre of the screen
/// with the menu bar, and show it without making it key or activating
/// Macalla. That screen is the one Tauri calls the primary monitor: AppKit
/// lists it first (NSScreen.h), and its frame, like the monitor's size,
/// includes the Dock's area.
pub(crate) fn show(app: &AppHandle<Wry>, width: f64, height: f64, bottom_margin: f64) {
    native_panel::with_panel(app, Kind::Overlay, "show", move |panel, mtm| {
        place_and_show(panel, mtm, width, height, bottom_margin);
    });
}

/// [`show`]'s work, on the main thread.
fn place_and_show(
    panel: &NSPanel,
    mtm: MainThreadMarker,
    width: f64,
    height: f64,
    bottom_margin: f64,
) {
    if let Some(screen) = NSScreen::screens(mtm).firstObject() {
        let area = screen.frame();
        let (x, y) = bottom_centre(
            (area.origin.x, area.origin.y, area.size.width),
            width,
            bottom_margin,
        );
        let mut frame = panel.frame();
        frame.origin.x = x;
        frame.origin.y = y;
        frame.size.width = width;
        frame.size.height = height;
        panel.setFrame_display(frame, false);
    }
    panel.orderFrontRegardless();
}

/// Hide the panel. `orderOut:` activates nothing.
pub(crate) fn hide(app: &AppHandle<Wry>) {
    native_panel::hide(app, Kind::Overlay);
}

/// Show Tauri's own overlay window without making it key, when the panel
/// could not be set up. Tauri's `show()` calls `makeKeyAndOrderFront:`.
/// Checked again on the main thread: if the web view has moved to the panel
/// since this was asked, the panel is shown instead, `width` by `height`
/// and `bottom_margin` up, as [`show`] would, and Tauri's window, now
/// empty, stays hidden.
pub(crate) fn show_window(
    overlay: &WebviewWindow<Wry>,
    width: f64,
    height: f64,
    bottom_margin: f64,
) {
    let target = overlay.clone();
    let shown = overlay.run_on_main_thread(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if in_panel() {
            native_panel::now(Kind::Overlay, |panel, mtm| {
                place_and_show(panel, mtm, width, height, bottom_margin);
            });
            return;
        }
        if let Some(window) = native_panel::ns_window(&target, mtm) {
            window.orderFrontRegardless();
        }
    });
    if let Err(e) = shown {
        tracing::info!("could not show the overlay: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_sits_centred_above_the_bottom_of_the_screen() {
        assert_eq!(
            bottom_centre((0.0, 0.0, 1512.0), 360.0, 72.0),
            (576.0, 72.0)
        );
        // A screen left of and below the menu bar's: AppKit's coordinates
        // carry its origin.
        assert_eq!(
            bottom_centre((-1920.0, -200.0, 1920.0), 360.0, 72.0),
            (-1140.0, -128.0)
        );
    }
}
