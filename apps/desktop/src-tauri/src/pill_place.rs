// SPDX-License-Identifier: MIT
//! Where the meeting pill goes, as plain arithmetic: no window, no monitor,
//! no AppKit, so every rule here is tested without one.
//!
//! Every rectangle is in logical points with the origin at the top left of
//! the primary screen and y growing downwards, as Tauri and tao give a
//! monitor's work area. AppKit counts from the bottom instead; [`appkit_origin`]
//! turns one into the other at the last moment.
//!
//! The pill sits on the right edge of a screen's work area (the part the
//! menu bar, the Dock or the taskbar leave), [`EDGE_MARGIN`] in from it. Its
//! height on that edge is a *top*: how far its top is below the work area's.
//! A screen has no top until the pill is dragged on it, and then it is
//! remembered per screen ([`setting_key`]). Opening the panel keeps the same
//! top and edge, and moves up only when the panel would otherwise run off
//! the bottom of the screen or over the dictation overlay.

/// A rectangle in logical points, top-left origin, y downwards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A width and a height in logical points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Size {
    pub width: f64,
    pub height: f64,
}

/// How far the pill sits in from the screen's right edge.
pub(crate) const EDGE_MARGIN: f64 = 12.0;

/// The collapsed pill: a recording dot and the elapsed time, wide enough for
/// hh:mm:ss.
pub(crate) const COLLAPSED: Size = Size {
    width: 100.0,
    height: 28.0,
};

/// The open panel: the live transcript and My notes.
pub(crate) const OPEN: Size = Size {
    width: 360.0,
    height: 440.0,
};

/// The least room left between the pill and the dictation overlay.
const OVERLAY_GAP: f64 = 12.0;

/// The settings key prefix for a remembered top, followed by the screen's key.
const SETTING_PREFIX: &str = "pill_top:";

/// Where the pill goes on a screen whose work area is `area`, `size` big, at
/// the remembered `top` or, without one, a third of the way down. `clear` is
/// the dictation overlay's rectangle, which the pill must never cover.
pub(crate) fn frame(area: Rect, size: Size, clear: Option<Rect>, top: Option<f64>) -> Rect {
    let top = clamp_top(area, size, clear, top.unwrap_or_else(|| default_top(area)));
    Rect {
        x: left(area, size),
        y: area.y + top,
        width: size.width,
        height: size.height,
    }
}

/// A third of the way down the work area.
fn default_top(area: Rect) -> f64 {
    area.height / 3.0
}

/// The left edge of a window `size` wide against the work area's right edge.
fn left(area: Rect, size: Size) -> f64 {
    area.x + area.width - size.width - EDGE_MARGIN
}

/// `top`, moved as little as it takes for a window `size` big to fit inside
/// `area` and stay clear of `clear`.
pub(crate) fn clamp_top(area: Rect, size: Size, clear: Option<Rect>, top: f64) -> f64 {
    let top = if top.is_finite() {
        top
    } else {
        default_top(area)
    };
    let mut lowest = area.height - size.height;
    if let Some(clear) = clear {
        let x = left(area, size);
        let columns_meet = x < clear.x + clear.width && clear.x < x + size.width;
        let on_this_screen = clear.y >= area.y && clear.y < area.y + area.height;
        if columns_meet && on_this_screen {
            lowest = lowest.min(clear.y - OVERLAY_GAP - area.y - size.height);
        }
    }
    // On a screen too small for the window, its top edge stays on screen.
    top.min(lowest).max(0.0)
}

/// The top after a vertical drag of `dy` points that began at `from`.
pub(crate) fn dragged_top(area: Rect, size: Size, clear: Option<Rect>, from: f64, dy: f64) -> f64 {
    clamp_top(area, size, clear, from + dy)
}

/// The dictation overlay's rectangle on the screen whose full frame is
/// `screen`: centred along the bottom, `bottom_margin` above it, as
/// `dictation.rs` places it.
pub(crate) fn overlay_rect(screen: Rect, size: Size, bottom_margin: f64) -> Rect {
    Rect {
        x: screen.x + (screen.width - size.width) / 2.0,
        y: screen.y + screen.height - size.height - bottom_margin,
        width: size.width,
        height: size.height,
    }
}

/// `rect`'s bottom-left corner in AppKit's coordinates, which count up from
/// the bottom of the primary screen, `primary_height` tall. Only the macOS
/// panel needs it; its tests run everywhere.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn appkit_origin(primary_height: f64, rect: Rect) -> (f64, f64) {
    (rect.x, primary_height - rect.y - rect.height)
}

/// A screen's key for its remembered top: its name, and its size, so that
/// two different screens that report the same name are still told apart.
/// No name, and only the size tells them apart.
// build-less: name and size, not a hardware id. Two identical monitors of the
// same size share one remembered top; a hardware id (macOS's display UUID)
// needs a CoreGraphics dependency this crate does not have. Upgrade if
// people with two identical monitors ask for a height each.
pub(crate) fn screen_key(name: Option<&str>, size: Size) -> String {
    format!(
        "{}@{}x{}",
        name.unwrap_or(""),
        size.width.round(),
        size.height.round()
    )
}

/// The settings key under which the top on screen `screen_key` is kept.
pub(crate) fn setting_key(screen_key: &str) -> String {
    format!("{SETTING_PREFIX}{screen_key}")
}

/// A remembered top as stored, or `None` for anything that is not a usable
/// distance.
pub(crate) fn parse_top(stored: &str) -> Option<f64> {
    stored
        .parse::<f64>()
        .ok()
        .filter(|top| top.is_finite() && *top >= 0.0)
}

/// What showing or hiding the pill a live meeting's events call for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Show,
    Hide,
    Nothing,
}

/// Which live meeting the pill is shown for, if any.
#[derive(Debug, Default)]
pub(crate) struct Shown(Option<u64>);

impl Shown {
    /// On `live-meeting-progress` for `job`.
    pub(crate) fn on_progress(&mut self, job: u64) -> Change {
        if self.0 == Some(job) {
            return Change::Nothing;
        }
        self.0 = Some(job);
        Change::Show
    }

    /// On `live-meeting-ended` for `job`.
    pub(crate) fn on_ended(&mut self, job: u64) -> Change {
        if self.0 != Some(job) {
            return Change::Nothing;
        }
        self.0 = None;
        Change::Hide
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1440 by 900 screen whose work area starts under a 25-point menu bar.
    const AREA: Rect = Rect {
        x: 0.0,
        y: 25.0,
        width: 1440.0,
        height: 875.0,
    };

    #[test]
    fn with_no_remembered_top_the_pill_sits_a_third_of_the_way_down_the_right_edge() {
        let placed = frame(AREA, COLLAPSED, None, None);
        assert_eq!(
            placed,
            Rect {
                x: 1440.0 - 100.0 - 12.0,
                y: 25.0 + 875.0 / 3.0,
                width: 100.0,
                height: 28.0,
            }
        );
    }

    #[test]
    fn a_remembered_top_is_used_on_a_screen_left_of_the_primary_one() {
        let left = Rect {
            x: -1920.0,
            y: -200.0,
            width: 1920.0,
            height: 1080.0,
        };
        assert_eq!(
            frame(left, COLLAPSED, None, Some(400.0)),
            Rect {
                x: -1920.0 + 1920.0 - 100.0 - 12.0,
                y: -200.0 + 400.0,
                width: 100.0,
                height: 28.0,
            }
        );
    }

    #[test]
    fn a_top_past_either_end_of_the_screen_is_brought_back_onto_it() {
        assert_eq!(clamp_top(AREA, COLLAPSED, None, -50.0), 0.0);
        assert_eq!(clamp_top(AREA, COLLAPSED, None, 5000.0), 875.0 - 28.0);
        assert_eq!(clamp_top(AREA, COLLAPSED, None, f64::NAN), 875.0 / 3.0);
    }

    #[test]
    fn opening_keeps_the_top_and_the_edge_when_the_panel_fits() {
        let collapsed = frame(AREA, COLLAPSED, None, Some(200.0));
        let open = frame(AREA, OPEN, None, Some(200.0));
        assert_eq!(open.y, collapsed.y);
        assert_eq!(open.x + open.width, collapsed.x + collapsed.width);
        assert_eq!((open.width, open.height), (360.0, 440.0));
    }

    #[test]
    fn opening_low_on_the_screen_moves_up_only_as_far_as_the_panel_needs() {
        let open = frame(AREA, OPEN, None, Some(800.0));
        assert_eq!(open.y, 25.0 + 875.0 - 440.0);
        // And collapsing again puts the pill back where it was.
        assert_eq!(frame(AREA, COLLAPSED, None, Some(800.0)).y, 25.0 + 800.0);
    }

    #[test]
    fn a_drag_moves_the_top_by_the_drag_and_stays_on_the_screen() {
        assert_eq!(dragged_top(AREA, COLLAPSED, None, 300.0, 40.0), 340.0);
        assert_eq!(dragged_top(AREA, COLLAPSED, None, 300.0, -40.0), 260.0);
        assert_eq!(dragged_top(AREA, COLLAPSED, None, 300.0, -900.0), 0.0);
        assert_eq!(dragged_top(AREA, COLLAPSED, None, 300.0, 900.0), 847.0);
    }

    #[test]
    fn the_overlay_is_centred_above_the_bottom_of_its_screen() {
        let screen = Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        assert_eq!(
            overlay_rect(
                screen,
                Size {
                    width: 360.0,
                    height: 96.0
                },
                72.0
            ),
            Rect {
                x: 540.0,
                y: 900.0 - 72.0 - 96.0,
                width: 360.0,
                height: 96.0,
            }
        );
    }

    /// A narrow screen, where the open panel's column reaches the overlay's.
    const NARROW: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 700.0,
    };
    const NARROW_OVERLAY: Rect = Rect {
        x: 320.0,
        y: 532.0,
        width: 360.0,
        height: 96.0,
    };

    #[test]
    fn the_panel_never_covers_the_overlay_when_their_columns_meet() {
        let open = frame(NARROW, OPEN, Some(NARROW_OVERLAY), Some(300.0));
        assert!(open.x < NARROW_OVERLAY.x + NARROW_OVERLAY.width);
        assert_eq!(open.y + open.height, 532.0 - 12.0);
    }

    #[test]
    fn the_pill_ignores_the_overlay_when_their_columns_do_not_meet() {
        // The collapsed pill on the narrow screen is far right of the overlay.
        assert_eq!(
            frame(NARROW, COLLAPSED, Some(NARROW_OVERLAY), Some(650.0)).y,
            650.0
        );
        // And an overlay on another screen, stacked above this one, is no
        // concern even where the columns meet.
        let above = Rect {
            y: -500.0,
            ..NARROW_OVERLAY
        };
        assert_eq!(frame(NARROW, OPEN, Some(above), Some(260.0)).y, 260.0);
    }

    #[test]
    fn appkit_counts_up_from_the_bottom_of_the_primary_screen() {
        let rect = Rect {
            x: 1328.0,
            y: 316.0,
            width: 100.0,
            height: 28.0,
        };
        assert_eq!(appkit_origin(900.0, rect), (1328.0, 900.0 - 316.0 - 28.0));
        // A screen below the primary one has a negative AppKit y.
        let below = Rect { y: 1000.0, ..rect };
        assert_eq!(appkit_origin(900.0, below), (1328.0, -128.0));
    }

    #[test]
    fn a_screen_is_known_by_its_name_and_size() {
        let size = Size {
            width: 1512.0,
            height: 982.0,
        };
        assert_eq!(
            screen_key(Some("Monitor #41"), size),
            "Monitor #41@1512x982"
        );
        assert_eq!(screen_key(None, size), "@1512x982");
        assert_ne!(
            screen_key(Some("Monitor #41"), size),
            screen_key(
                Some("Monitor #41"),
                Size {
                    width: 2560.0,
                    height: 1440.0
                }
            )
        );
        assert_eq!(setting_key("@1512x982"), "pill_top:@1512x982");
    }

    #[test]
    fn only_a_finite_distance_reads_back_as_a_top() {
        assert_eq!(parse_top("312.5"), Some(312.5));
        assert_eq!(parse_top("0"), Some(0.0));
        for bad in ["", "high", "-4", "NaN", "inf"] {
            assert_eq!(parse_top(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_pill_shows_once_per_meeting_and_hides_when_that_meeting_ends() {
        let mut shown = Shown::default();
        assert_eq!(shown.on_progress(7), Change::Show);
        assert_eq!(shown.on_progress(7), Change::Nothing);
        assert_eq!(shown.on_ended(6), Change::Nothing, "another job's end");
        assert_eq!(shown.on_ended(7), Change::Hide);
        assert_eq!(shown.on_ended(7), Change::Nothing);
        assert_eq!(shown.on_progress(8), Change::Show);
    }
}
