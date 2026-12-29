// SPDX-License-Identifier: MIT
//! A Tauri web view in a native non-activating panel, so a click on it
//! leaves the app the person was working in active. Two windows use it: the
//! dictation overlay (`overlay_panel`) and the meeting pill (`pill`). The
//! one difference between them is [`may_become_key`]: the overlay never
//! becomes the key window, and the pill does while its panel is open, so
//! its My notes field can take typing without Macalla coming forward.
//!
//! Tauri makes every window a plain `NSWindow`. A click on one activates the
//! app that owns it, whatever `focusable` and `acceptFirstMouse` say, and an
//! Option-click hides the app that was in front.
//! `NSWindowStyleMaskNonactivatingPanel` stops both, but AppKit honours it
//! only on a panel (NSWindow.h: "Only applicable for `NSPanel` (or a
//! subclass thereof)"), and a panel settles whether it activates when it is
//! made, so the style has to be there from `init`.
//!
//! So [`install`] makes a panel of its own, with that style from the start,
//! and moves the window's web view into it, once, at setup. Tauri's window
//! stays, hidden, holding an empty placeholder view, and keeps everything
//! Tauri knows the window by: its label, its capability, its events and the
//! web view's IPC, none of which ask which native window the web view is in.
//! From then on the panel is shown, placed and hidden through [`with_panel`]
//! and [`now`], and Tauri's window is never shown again.
//!
//! If the web view is not laid out as expected, [`install`] leaves it where
//! it is with a warning, [`in_panel`] says no, and the window stays Tauri's:
//! it still works, but a click on it activates Macalla.
//!
//! `worksWhenModal` stays NO, so while a window of Macalla's runs modally
//! the panels take no clicks.
//!
//! Nothing here changes the class of an object Tauri made, so nothing needs
//! undoing at exit. Each panel is kept for the life of the process and never
//! released; Tauri's window may be released at exit like any other, holding
//! only the placeholder.

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject};
use objc2::{define_class, msg_send, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSPanel, NSResponder, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use std::cell::OnceCell;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, WebviewWindow, Wry};

/// Which window's panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The dictation overlay.
    Overlay,
    /// The meeting pill.
    Pill,
}

impl Kind {
    fn index(self) -> usize {
        match self {
            Kind::Overlay => 0,
            Kind::Pill => 1,
        }
    }

    /// For the log.
    fn name(self) -> &'static str {
        match self {
            Kind::Overlay => "overlay",
            Kind::Pill => "pill",
        }
    }
}

/// Whether a panel of `kind` may become the key window, with the pill's
/// panel open (`pill_open`) or not. The overlay never may: a click on its
/// buttons must leave the keyboard where the person was typing. The pill
/// may only while its panel is open, for My notes; collapsed, a click opens
/// it and nothing more.
pub(crate) fn may_become_key(kind: Kind, pill_open: bool) -> bool {
    match kind {
        Kind::Overlay => false,
        Kind::Pill => pill_open,
    }
}

/// Whether the pill's panel is open, as [`may_become_key`] reads it. Set on
/// the main thread by [`set_pill_open`], read there by AppKit.
static PILL_OPEN: AtomicBool = AtomicBool::new(false);

/// Say whether the pill's panel is open, before it is placed and made key.
pub(crate) fn set_pill_open(open: bool) {
    PILL_OPEN.store(open, Ordering::Relaxed);
}

define_class!(
    // SAFETY: `NSPanel` may be subclassed, the chain named is its real one,
    // the class adds no instance variables, and it overrides two methods
    // with the types NSWindow.h declares for them (below). Every `NSWindow`
    // is used on the main thread only, which `MainThreadOnly` enforces.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MacallaOverlayPanel"]
    struct OverlayPanel;

    impl OverlayPanel {
        // SAFETY: NSWindow.h declares `canBecomeKeyWindow` as a read-only
        // BOOL property, so the getter takes nothing and returns BOOL.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            may_become_key(Kind::Overlay, false)
        }

        // SAFETY: as above, for `canBecomeMainWindow`.
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

define_class!(
    // SAFETY: as for `OverlayPanel`.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MacallaPillPanel"]
    struct PillPanel;

    impl PillPanel {
        // SAFETY: as for `OverlayPanel`'s.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            may_become_key(Kind::Pill, PILL_OPEN.load(Ordering::Relaxed))
        }

        // SAFETY: as for `OverlayPanel`'s. Never main: the main window stays
        // Macalla's settings window, and does not come forward.
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

/// A borderless, non-activating panel of class `T` over the same screen area
/// as `like`'s content.
fn new_panel<T: ClassType + MainThreadOnly>(mtm: MainThreadMarker, like: &NSWindow) -> Retained<T> {
    let rect = like.contentRectForFrameRect(like.frame());
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    // SAFETY: `initWithContentRect:styleMask:backing:defer:` is `NSWindow`'s
    // designated initialiser, and its arguments here have the types
    // NSWindow.h declares: an `NSRect`, an `NSWindowStyleMask`, an
    // `NSBackingStoreType` and a BOOL. `T` is one of this module's panel
    // classes, which add no instance variables and do not override `init`,
    // so the inherited initialiser initialises the whole object, once.
    unsafe {
        msg_send![
            T::alloc(mtm),
            initWithContentRect: rect,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    }
}

/// A panel of the class `kind` takes.
fn panel_for(kind: Kind, mtm: MainThreadMarker, like: &NSWindow) -> Retained<NSPanel> {
    match kind {
        Kind::Overlay => Retained::into_super(new_panel::<OverlayPanel>(mtm, like)),
        Kind::Pill => Retained::into_super(new_panel::<PillPanel>(mtm, like)),
    }
}

/// Whether each kind's web view is in its panel. Readable from any thread;
/// set once, on the main thread, by [`install`].
static IN_PANEL: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

thread_local! {
    /// The panels, on the main thread, the only one that touches them. Never
    /// dropped: each lives as long as the process.
    static PANELS: [OnceCell<ManuallyDrop<Retained<NSPanel>>>; 2] =
        const { [OnceCell::new(), OnceCell::new()] };
}

/// Whether `kind`'s window is shown and hidden through its panel rather than
/// through Tauri's window.
pub(crate) fn in_panel(kind: Kind) -> bool {
    IN_PANEL[kind.index()].load(Ordering::Relaxed)
}

/// Why a web view was left in Tauri's window.
#[derive(Debug, PartialEq, Eq)]
enum Layout {
    /// The window has no content view.
    NoContentView,
    /// WebKit's web view class is not loaded.
    NoWebKit,
    /// The content view is the web view itself, not a view holding it.
    ContentIsWebView,
    /// The content view is tao's own view: the web view was added to the
    /// window as a child, as wry does for more than one web view per window.
    ContentIsTaoView,
    /// The content view holds this many views, not one.
    Children(usize),
    /// The content view's one child is not a web view.
    NotAWebView,
}

/// Whether a content view of class `content`, holding `children` views of
/// which the first has class `first`, is laid out as wry lays out a
/// window's only web view: a view that is neither a web view nor tao's own
/// view (`tao_view`), holding exactly one view, the web view (`webview`, or
/// a subclass of it). Moving tao's own view would take the window's input
/// handling with it.
fn check_layout(
    content: &AnyClass,
    children: usize,
    first: Option<&AnyClass>,
    webview: Option<&AnyClass>,
    tao_view: Option<&AnyClass>,
) -> Result<(), Layout> {
    let Some(webview) = webview else {
        return Err(Layout::NoWebKit);
    };
    if descends_from(content, webview) {
        return Err(Layout::ContentIsWebView);
    }
    if tao_view.is_some_and(|tao_view| descends_from(content, tao_view)) {
        return Err(Layout::ContentIsTaoView);
    }
    if children != 1 {
        return Err(Layout::Children(children));
    }
    match first {
        Some(first) if descends_from(first, webview) => Ok(()),
        _ => Err(Layout::NotAWebView),
    }
}

/// The class of `object` as the runtime sees it.
fn class_of(object: &AnyObject) -> &'static AnyClass {
    object.class()
}

/// Whether `class` is `ancestor` or one of its subclasses.
fn descends_from(class: &AnyClass, ancestor: &AnyClass) -> bool {
    let mut class = Some(class);
    while let Some(current) = class {
        if std::ptr::eq(current, ancestor) {
            return true;
        }
        class = current.superclass();
    }
    false
}

/// Tauri's native window for `window`, on the main thread only.
pub(crate) fn ns_window(
    window: &WebviewWindow<Wry>,
    _mtm: MainThreadMarker,
) -> Option<Retained<NSWindow>> {
    let pointer = match window.ns_window() {
        Ok(pointer) => pointer.cast::<NSWindow>(),
        Err(e) => {
            tracing::warn!("no native window for {}: {e}", window.label());
            return None;
        }
    };
    // SAFETY: Tauri returns a live, autoreleased `NSWindow` pointer (or
    // null, which `retain` turns into `None`); retaining it keeps it alive
    // past the autorelease pool, and the main-thread marker says this runs
    // where AppKit requires.
    unsafe { Retained::retain(pointer) }
}

/// Settings the panel takes from Tauri's window, so it looks and stacks as
/// `tauri.conf.json` says, and the ones only a panel has.
fn configure(panel: &NSPanel, window: &NSWindow) {
    panel.setTitle(&window.title());
    // `alwaysOnTop`, which tao makes the floating window level.
    panel.setLevel(window.level());
    panel.setOpaque(window.isOpaque());
    panel.setBackgroundColor(Some(&window.backgroundColor()));
    panel.setHasShadow(window.hasShadow());
    panel.setAcceptsMouseMovedEvents(window.acceptsMouseMovedEvents());
    // `visibleOnAllWorkspaces` gives every Space; the panel also goes over
    // another app's full-screen window, and stays put, like any heads-up
    // display, while Mission Control rearranges windows.
    panel.setCollectionBehavior(
        window.collectionBehavior()
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary,
    );
    // A panel hides whenever its app is not active by default, and Macalla
    // is almost never the active app while dictating or in a call.
    panel.setHidesOnDeactivate(false);
    // While a window of Macalla's runs modally, the panel takes no clicks.
    panel.setWorksWhenModal(false);
    // SAFETY: the panel is kept for the life of the process and never
    // closed, and turning this off only means a close would not release it.
    unsafe { panel.setReleasedWhenClosed(false) };
}

/// Move `window`'s web view into a non-activating panel of `kind`. Call
/// once, on the main thread, after the window exists and before it is first
/// shown. On any surprise, leave the window as it is and say why.
pub(crate) fn install(kind: Kind, window: &WebviewWindow<Wry>) {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!(
            kind = kind.name(),
            "panel set up off the main thread; skipped"
        );
        return;
    };
    if in_panel(kind) {
        return;
    }
    let Some(ns) = ns_window(window, mtm) else {
        return;
    };
    let Some(content) = ns.contentView() else {
        skipped(kind, &Layout::NoContentView);
        return;
    };
    let subviews = content.subviews();
    let first = subviews.firstObject();
    if let Err(layout) = check_layout(
        class_of(&content),
        subviews.count(),
        first.as_deref().map(|view| class_of(view)),
        AnyClass::get(c"WKWebView"),
        AnyClass::get(c"TaoView"),
    ) {
        skipped(kind, &layout);
        return;
    }

    let panel = panel_for(kind, mtm, &ns);
    configure(&panel, &ns);
    // Tao reads the window's content view back and expects one, so the
    // window keeps an empty view of the same size in place of the web view's.
    let placeholder = NSView::initWithFrame(NSView::alloc(mtm), content.frame());
    ns.setContentView(Some(&placeholder));
    // wry's view already resizes with whatever holds it.
    panel.setContentView(Some(&content));
    PANELS.with(|cells| {
        let _ = cells[kind.index()].set(ManuallyDrop::new(panel));
    });
    IN_PANEL[kind.index()].store(true, Ordering::Relaxed);
    tracing::info!(
        kind = kind.name(),
        "the web view is in a non-activating panel"
    );
}

fn skipped(kind: Kind, layout: &Layout) {
    tracing::warn!(
        kind = kind.name(),
        ?layout,
        "the web view is not laid out as expected; it stays in its own window, and a click on it activates Macalla"
    );
}

/// Run `f` with `kind`'s panel now, if this is the main thread and there is
/// a panel. Says whether it ran.
pub(crate) fn now(kind: Kind, f: impl FnOnce(&NSPanel, MainThreadMarker)) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    PANELS.with(|cells| match cells[kind.index()].get() {
        Some(panel) => {
            f(panel, mtm);
            true
        }
        None => false,
    })
}

/// Run `f` with `kind`'s panel on the main thread, if there is a panel.
pub(crate) fn with_panel(
    app: &AppHandle<Wry>,
    kind: Kind,
    what: &'static str,
    f: impl FnOnce(&NSPanel, MainThreadMarker) + Send + 'static,
) {
    let ran = app.run_on_main_thread(move || {
        now(kind, f);
    });
    if let Err(e) = ran {
        tracing::info!(kind = kind.name(), "could not {what} the panel: {e}");
    }
}

/// Hide `kind`'s panel. `orderOut:` activates nothing.
pub(crate) fn hide(app: &AppHandle<Wry>, kind: Kind) {
    with_panel(app, kind, "hide", |panel, _| panel.orderOut(None));
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ClassBuilder;
    use objc2::sel;
    use std::ffi::CStr;

    /// A class named `name` under `superclass`, registered once.
    fn class(name: &CStr, superclass: &AnyClass) -> &'static AnyClass {
        if let Some(class) = AnyClass::get(name) {
            return class;
        }
        ClassBuilder::new(name, superclass)
            .expect("an unused class name")
            .register()
    }

    #[test]
    fn the_overlay_never_becomes_key_and_the_pill_only_while_open() {
        for open in [false, true] {
            assert!(!may_become_key(Kind::Overlay, open), "overlay, open {open}");
        }
        assert!(!may_become_key(Kind::Pill, false), "the collapsed pill");
        assert!(may_become_key(Kind::Pill, true), "the open pill");
    }

    #[test]
    fn each_panel_is_an_nspanel_that_overrides_becoming_key_and_main() {
        for (panel, name) in [
            (OverlayPanel::class(), c"MacallaOverlayPanel"),
            (PillPanel::class(), c"MacallaPillPanel"),
        ] {
            assert_eq!(panel.name(), name);
            assert!(std::ptr::eq(
                panel.superclass().expect("a superclass"),
                NSPanel::class()
            ));
            assert!(descends_from(panel, NSWindow::class()));
            for selector in [sel!(canBecomeKeyWindow), sel!(canBecomeMainWindow)] {
                let ours = panel.instance_method(selector).expect("the override");
                let inherited = NSPanel::class()
                    .instance_method(selector)
                    .expect("AppKit's own");
                assert_ne!(
                    ours.implementation() as usize,
                    inherited.implementation() as usize,
                    "{name:?} overrides {selector:?}"
                );
            }
        }
    }

    #[test]
    fn wrys_layout_is_accepted_and_a_subclassed_web_view_too() {
        let webview = class(c"MacallaTestWebView", NSObject::class());
        let observed = class(c"MacallaTestObservedWebView", webview);
        let parent = class(c"MacallaTestWebViewParent", NSObject::class());
        assert_eq!(
            check_layout(parent, 1, Some(webview), Some(webview), None),
            Ok(())
        );
        assert_eq!(
            check_layout(parent, 1, Some(observed), Some(webview), None),
            Ok(())
        );
    }

    #[test]
    fn any_other_layout_is_refused() {
        // Names of its own: tests run in parallel, and one name is
        // registered once.
        let webview = class(c"MacallaTestRefusedWebView", NSObject::class());
        let parent = class(c"MacallaTestRefusedParent", NSObject::class());
        let other = class(c"MacallaTestOtherView", NSObject::class());
        assert_eq!(
            check_layout(parent, 1, Some(webview), None, None),
            Err(Layout::NoWebKit)
        );
        assert_eq!(
            check_layout(webview, 0, None, Some(webview), None),
            Err(Layout::ContentIsWebView)
        );
        assert_eq!(
            check_layout(parent, 0, None, Some(webview), None),
            Err(Layout::Children(0))
        );
        assert_eq!(
            check_layout(parent, 2, Some(webview), Some(webview), None),
            Err(Layout::Children(2))
        );
        assert_eq!(
            check_layout(parent, 1, Some(other), Some(webview), None),
            Err(Layout::NotAWebView)
        );
        // wry's child layout: tao's own view, holding the web view.
        let tao_view = class(c"MacallaTestTaoView", NSObject::class());
        let observed_tao_view = class(c"MacallaTestObservedTaoView", tao_view);
        for content in [tao_view, observed_tao_view] {
            assert_eq!(
                check_layout(content, 1, Some(webview), Some(webview), Some(tao_view)),
                Err(Layout::ContentIsTaoView)
            );
        }
        assert_eq!(
            check_layout(parent, 1, Some(webview), Some(webview), Some(tao_view)),
            Ok(()),
            "wry's own parent view is not tao's"
        );
        assert_eq!(
            check_layout(parent, 1, None, Some(webview), None),
            Err(Layout::NotAWebView)
        );
    }
}
