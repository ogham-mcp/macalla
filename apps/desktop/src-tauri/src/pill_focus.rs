// SPDX-License-Identifier: MIT
//! Where the keyboard goes as the meeting pill opens and collapses on
//! Windows, as plain decisions with no Win32 in them, so they are tested on
//! every platform. `pill.rs` makes the calls, through `overlay_windows`.
//!
//! The collapsed pill is shown and clicked without taking focus: its window
//! carries `WS_EX_NOACTIVATE`, so a click to open it, or a drag along the
//! edge, leaves the person's app in front. Opening clears it, so the panel
//! can take the keyboard for My notes, and remembers the window that had the
//! foreground. Collapsing, or the meeting's end, sets it again and gives the
//! foreground back to that window, if the pill still has it (the person has
//! not moved on to another app meanwhile) and that window still exists.
//!
//! That is the window that had the foreground when the panel opened, not
//! the last one the person used: one they visited while the panel was open
//! and then came back from to the pill is not remembered, and the one before
//! it gets the foreground back. Accepted as it is.
// Used only by the Windows build and the tests.
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

/// A window handle, as a number: Win32's `HWND`, kept and compared here but
/// never used as a pointer.
pub(crate) type Handle = isize;

/// One thing the pill's window has done to it on Windows, as it opens,
/// collapses or hides; `pill.rs` makes the call for each, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Remember the window with the foreground, to give it back later
    /// ([`FocusReturn::opened`]).
    Remember,
    /// Clear `WS_EX_NOACTIVATE`, so the window can be brought forward.
    AllowActivation,
    /// Give the pill's own window the foreground, and with it the keyboard.
    /// Through Win32 and not tao's `set_focus`, which does nothing for a
    /// window tao did not show itself: the pill is shown through Win32
    /// (`overlay_windows::show`), so tao takes it for hidden.
    ForegroundPill,
    /// Give the foreground back ([`FocusReturn::collapsed`]).
    GiveBack,
    /// Set `WS_EX_NOACTIVATE`, so a click or a show takes no focus.
    TakeNoActivation,
    /// Show the window, taking no focus.
    Show,
    /// Hide the window.
    Hide,
}

/// The panel opens: the click that opened it is this process's last input,
/// so Windows lets it take the foreground.
pub(crate) fn opening() -> &'static [Step] {
    &[Step::Remember, Step::AllowActivation, Step::ForegroundPill]
}

/// The panel collapses into the pill.
pub(crate) fn collapsing() -> &'static [Step] {
    &[Step::GiveBack, Step::TakeNoActivation, Step::Show]
}

/// The pill hides at the meeting's end, left taking no activation for the
/// next meeting's show.
pub(crate) fn hiding() -> &'static [Step] {
    &[Step::GiveBack, Step::TakeNoActivation, Step::Hide]
}

/// The window to give the foreground back to when the panel collapses.
#[derive(Debug, Default)]
pub(crate) struct FocusReturn {
    to: Option<Handle>,
}

impl FocusReturn {
    /// The panel opens while `foreground` has the foreground: remember it,
    /// unless it is the pill itself, already open, or there is none, which
    /// keeps the window remembered before.
    pub(crate) fn opened(&mut self, foreground: Option<Handle>, pill: Handle) {
        if let Some(window) = foreground.filter(|w| *w != pill) {
            self.to = Some(window);
        }
    }

    /// The panel collapses, or the pill hides, while `foreground` has the
    /// foreground: the window to bring back, if the pill still has the
    /// foreground and the window remembered still `exists`. Forgets it
    /// either way.
    pub(crate) fn collapsed(
        &mut self,
        foreground: Option<Handle>,
        pill: Handle,
        exists: impl Fn(Handle) -> bool,
    ) -> Option<Handle> {
        let to = self.to.take()?;
        (foreground == Some(pill) && exists(to)).then_some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PILL: Handle = 0x100;
    const EDITOR: Handle = 0x200;
    const BROWSER: Handle = 0x300;

    fn any(_: Handle) -> bool {
        true
    }

    fn at(steps: &[Step], step: Step) -> usize {
        steps
            .iter()
            .position(|s| *s == step)
            .unwrap_or_else(|| panic!("{step:?} missing from {steps:?}"))
    }

    #[test]
    fn opening_foregrounds_the_pill_itself_after_clearing_no_activation() {
        let open = opening();
        assert!(
            at(open, Step::Remember) < at(open, Step::ForegroundPill),
            "the window that had the foreground is remembered before the pill takes it"
        );
        assert!(
            at(open, Step::AllowActivation) < at(open, Step::ForegroundPill),
            "a window that takes no activation cannot be brought forward"
        );
        assert!(!open.contains(&Step::TakeNoActivation), "{open:?}");
        assert!(!open.contains(&Step::GiveBack), "{open:?}");
    }

    #[test]
    fn collapsing_gives_back_then_takes_no_activation_and_shows() {
        let collapse = collapsing();
        assert!(at(collapse, Step::GiveBack) < at(collapse, Step::TakeNoActivation));
        assert!(at(collapse, Step::TakeNoActivation) < at(collapse, Step::Show));
        assert!(!collapse.contains(&Step::ForegroundPill), "{collapse:?}");
        assert!(!collapse.contains(&Step::AllowActivation), "{collapse:?}");
    }

    #[test]
    fn hiding_gives_back_and_leaves_no_activation_for_the_next_show() {
        let hide = hiding();
        assert!(at(hide, Step::GiveBack) < at(hide, Step::Hide));
        assert!(at(hide, Step::TakeNoActivation) < at(hide, Step::Hide));
        assert!(!hide.contains(&Step::ForegroundPill), "{hide:?}");
        assert!(!hide.contains(&Step::Show), "{hide:?}");
    }

    #[test]
    fn collapsing_gives_the_foreground_back_to_the_window_that_had_it() {
        let mut focus = FocusReturn::default();
        focus.opened(Some(EDITOR), PILL);
        assert_eq!(focus.collapsed(Some(PILL), PILL, any), Some(EDITOR));
        assert_eq!(
            focus.collapsed(Some(PILL), PILL, any),
            None,
            "given back once"
        );
    }

    #[test]
    fn opening_the_open_panel_again_keeps_the_window_remembered_before() {
        let mut focus = FocusReturn::default();
        focus.opened(Some(EDITOR), PILL);
        focus.opened(Some(PILL), PILL);
        focus.opened(None, PILL);
        assert_eq!(focus.collapsed(Some(PILL), PILL, any), Some(EDITOR));
    }

    #[test]
    fn a_window_that_has_gone_is_not_brought_back() {
        let mut focus = FocusReturn::default();
        focus.opened(Some(EDITOR), PILL);
        assert_eq!(focus.collapsed(Some(PILL), PILL, |w| w != EDITOR), None);
    }

    #[test]
    fn nothing_is_brought_back_once_the_person_has_moved_on() {
        let mut focus = FocusReturn::default();
        focus.opened(Some(EDITOR), PILL);
        assert_eq!(focus.collapsed(Some(BROWSER), PILL, any), None);
        // And it is forgotten, so a later collapse brings nothing back.
        assert_eq!(focus.collapsed(Some(PILL), PILL, any), None);
    }

    #[test]
    fn nothing_is_brought_back_when_nothing_had_the_foreground() {
        let mut focus = FocusReturn::default();
        focus.opened(None, PILL);
        assert_eq!(focus.collapsed(Some(PILL), PILL, any), None);
    }
}
