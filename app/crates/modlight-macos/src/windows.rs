//! The two things the app asks AppKit directly: bring its windows back from the tray,
//! and where on the screen a notice may go.

/// Unhide the app and bring every one of its windows forward. Must run on the main
/// thread (menu actions of the tray do); elsewhere it does nothing.
#[cfg(target_os = "macos")]
pub fn show_app_windows() {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.unhide(None);
    for window in app.windows().iter() {
        // Only what the tray hid: a window already on screen stays where it is, and one
        // without a title is not for a person (the app's own that is never shown).
        if !window.isVisible() && !window.title().is_empty() {
            window.makeKeyAndOrderFront(None);
        }
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

#[cfg(not(target_os = "macos"))]
pub fn show_app_windows() {}

/// Have the app's windows show the sRGB colours they are drawn in. A window draws in the
/// display's own numbers otherwise, and on a display wider than sRGB (every newer Mac's)
/// everything in it is too vivid: a picture in the editor looked other than in a browser,
/// and the frozen desktop of the region capture other than the desktop under it. Called
/// after every frame, for the windows it opened; main thread only.
#[cfg(target_os = "macos")]
pub fn show_srgb() {
    use objc2_app_kit::{NSApplication, NSColorSpace};
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let srgb = NSColorSpace::sRGBColorSpace();
    for window in NSApplication::sharedApplication(mtm).windows().iter() {
        // The windows the app draws itself; AppKit's own (menus, panels) manage theirs.
        if window.class().name() == c"WinitWindow"
            && window.colorSpace().is_none_or(|space| space != srgb)
        {
            window.setColorSpace(Some(&srgb));
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn show_srgb() {}

/// A rectangle as Cocoa gives it: x, y (up from the bottom of the primary display),
/// width, height.
pub type CocoaRect = (f64, f64, f64, f64);

/// One screen as Cocoa gives it: its frame and its visible frame.
pub type CocoaScreen = (CocoaRect, CocoaRect);

/// The visible frame of `screens[index]` in the desktop's points, origin at the top
/// left of the primary display, y down (where CoreGraphics, winit and the capture code
/// put things). `screens` is in `NSScreen.screens` order: Cocoa's y runs up from the
/// bottom of the first one (the display with the menu bar, at (0, 0)), so its height
/// turns every screen's y around, not the height of the screen measured (that is
/// right only for the first display and those of its height).
pub fn visible_in_desktop(screens: &[CocoaScreen], index: usize) -> Option<CocoaRect> {
    let primary_height = screens.first()?.0.3;
    let (_, visible) = *screens.get(index)?;
    Some((
        visible.0,
        primary_height - (visible.1 + visible.3),
        visible.2,
        visible.3,
    ))
}

/// The screens in `NSScreen.screens` order with their display ids, and which of them is
/// the main screen (the one with the key window, `mainScreen`).
#[cfg(target_os = "macos")]
pub(crate) fn cocoa_screens(
    mtm: objc2_foundation::MainThreadMarker,
) -> (Vec<(u32, CocoaScreen)>, Option<usize>) {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::{NSNumber, NSRect, NSString};

    let id_of = |screen: &NSScreen| -> u32 {
        screen
            .deviceDescription()
            .objectForKey(&NSString::from_str("NSScreenNumber"))
            .and_then(|n| n.downcast::<NSNumber>().ok())
            .map(|n| n.unsignedIntValue())
            .unwrap_or(0)
    };
    let rect = |r: NSRect| (r.origin.x, r.origin.y, r.size.width, r.size.height);
    let screens: Vec<(u32, CocoaScreen)> = NSScreen::screens(mtm)
        .iter()
        .map(|s| (id_of(&s), (rect(s.frame()), rect(s.visibleFrame()))))
        .collect();
    let main = NSScreen::mainScreen(mtm).map(|s| id_of(&s));
    let index = main.and_then(|id| screens.iter().position(|(i, _)| *i == id));
    (screens, index)
}

/// The main screen's area free of the menu bar and the Dock, in points, with the origin
/// at the top left: (x, y, width, height). `None` off the main thread.
#[cfg(target_os = "macos")]
pub fn visible_frame() -> Option<(f32, f32, f32, f32)> {
    use objc2_foundation::MainThreadMarker;

    let mtm = MainThreadMarker::new()?;
    let (screens, main) = cocoa_screens(mtm);
    let screens: Vec<CocoaScreen> = screens.into_iter().map(|(_, s)| s).collect();
    let (x, y, w, h) = visible_in_desktop(&screens, main.unwrap_or(0))?;
    Some((x as f32, y as f32, w as f32, h as f32))
}

#[cfg(not(target_os = "macos"))]
pub fn visible_frame() -> Option<(f32, f32, f32, f32)> {
    None
}

/// Every screen's area free of the menu bar and the Dock, in points, origin at the top
/// left of the primary screen (the one with the menu bar, where winit's window positions
/// start too): (x, y, width, height), the primary screen first. Empty off the main thread.
#[cfg(target_os = "macos")]
pub fn visible_frames() -> Vec<(f32, f32, f32, f32)> {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(mtm);
    // AppKit's origin is the bottom left of the primary screen, y up.
    let Some(primary_height) = screens.iter().next().map(|s| s.frame().size.height) else {
        return Vec::new();
    };
    screens
        .iter()
        .map(|screen| {
            let visible = screen.visibleFrame();
            (
                visible.origin.x as f32,
                (primary_height - (visible.origin.y + visible.size.height)) as f32,
                visible.size.width as f32,
                visible.size.height as f32,
            )
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub fn visible_frames() -> Vec<(f32, f32, f32, f32)> {
    Vec::new()
}

/// Whether the active app shows a window in full screen
/// (`CaptureHelpers.IsActiveWindowFullscreen`): the presentation options the active
/// app put into effect include full screen. `false` off the main thread.
#[cfg(target_os = "macos")]
pub fn active_window_fullscreen() -> bool {
    use objc2_app_kit::{NSApplication, NSApplicationPresentationOptions};
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    NSApplication::sharedApplication(mtm)
        .currentSystemPresentationOptions()
        .contains(NSApplicationPresentationOptions::FullScreen)
}

#[cfg(not(target_os = "macos"))]
pub fn active_window_fullscreen() -> bool {
    false
}

/// Raise a window of this app, found by its title, above the menu bar and the Dock and
/// onto every Space, as the region capture overlay must be (upstream's overlay covers the
/// taskbar). Main thread only; returns whether the window was found.
#[cfg(target_os = "macos")]
pub fn raise_overlay(title: &str) -> bool {
    use objc2_app_kit::{NSApplication, NSWindowCollectionBehavior};
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let mut found = false;
    for window in app.windows().iter() {
        if window.title().to_string() == title {
            // NSScreenSaverWindowLevel: over the menu bar, the Dock and full-screen apps.
            window.setLevel(1000);
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary,
            );
            // The window was made at the normal level, where AppKit keeps it under the
            // menu bar (a 1080 pt display gave a 924 pt window): over everything now, it
            // takes the whole display.
            if let Some(screen) = window.screen() {
                window.setFrame_display(screen.frame(), true);
            }
            found = true;
        }
    }
    found
}

#[cfg(not(target_os = "macos"))]
pub fn raise_overlay(_title: &str) -> bool {
    false
}

/// Whether [`veil_overlay`] makes a window see-through until [`reveal_overlay`].
pub const OVERLAY_VEILED: bool = cfg!(target_os = "macos");

/// Make a window of this app, found by its title, see-through until [`reveal_overlay`]:
/// a window put on screen before the GPU has drawn it shows AppKit's own grey background,
/// for as long as a game keeps the GPU busy. Main thread only; returns whether the window
/// was found.
pub fn veil_overlay(title: &str) -> bool {
    set_alpha(title, 0.0)
}

/// Make a window [`veil_overlay`] made see-through opaque again, once it has been drawn.
/// Main thread only; returns whether the window was found.
pub fn reveal_overlay(title: &str) -> bool {
    set_alpha(title, 1.0)
}

#[cfg(target_os = "macos")]
fn set_alpha(title: &str, alpha: f64) -> bool {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let mut found = false;
    for window in NSApplication::sharedApplication(mtm).windows().iter() {
        if window.title().to_string() == title {
            window.setAlphaValue(alpha);
            found = true;
        }
    }
    found
}

#[cfg(not(target_os = "macos"))]
fn set_alpha(_title: &str, _alpha: f64) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A MacBook (1440 by 900, the menu bar on it) with a 1920 by 1080 display to its
    /// right, tops aligned: Cocoa puts the external one at y = 900 - 1080 = -180. The
    /// key window is on the external display, so it is `mainScreen`.
    fn two_displays() -> Vec<CocoaScreen> {
        vec![
            ((0.0, 0.0, 1440.0, 900.0), (0.0, 70.0, 1440.0, 805.0)),
            (
                (1440.0, -180.0, 1920.0, 1080.0),
                (1440.0, -180.0, 1920.0, 1055.0),
            ),
        ]
    }

    #[test]
    fn visible_frames_are_measured_from_the_primary_display() {
        let screens = two_displays();
        // The primary display: under its 25 pt menu bar, above its 70 pt Dock.
        assert_eq!(
            visible_in_desktop(&screens, 0),
            Some((0.0, 25.0, 1440.0, 805.0))
        );
        // The external display's top is the desktop's 0 too; under the menu bar macOS
        // shows there (25 pt), not 205 pt down where the display's own height put it.
        assert_eq!(
            visible_in_desktop(&screens, 1),
            Some((1440.0, 25.0, 1920.0, 1055.0))
        );
        assert_eq!(visible_in_desktop(&screens, 2), None);
    }
}
