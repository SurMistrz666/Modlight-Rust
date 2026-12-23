//! A menu at the pointer that no click opened (`MainWindow.ShowTrayMenu`): the menu bar
//! extra's own, asked for by a hotkey. And the words of the app's own menu.

use std::any::Any;
use std::time::Duration;

/// The digits of the text beside a menu bar icon, all of one width: a clock in the menu bar's
/// own font pushes the icons to its left about with every second.
#[cfg(target_os = "macos")]
pub fn steady_digits(item: &objc2_app_kit::NSStatusItem) {
    use objc2_app_kit::{NSFont, NSFontWeightRegular};

    let Some(mtm) = objc2_foundation::MainThreadMarker::new() else {
        return;
    };
    if let Some(button) = item.button(mtm) {
        let size = NSFont::menuBarFontOfSize(0.0).pointSize();
        // SAFETY: a constant of AppKit's.
        let weight = unsafe { NSFontWeightRegular };
        let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
        button.setFont(Some(&font));
    }
}

/// Name the entries of the app's own menu, the one beside the apple, in the language of the
/// app. winit makes that menu, in English whatever the language.
pub fn name_app_menu() {
    #[cfg(target_os = "macos")]
    {
        use modlight_core::l10n::{mac, t};
        use objc2_app_kit::NSApplication;
        use objc2_foundation::{MainThreadMarker, NSString};

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let bar = NSApplication::sharedApplication(mtm).mainMenu();
        let first = bar.and_then(|bar| bar.itemAtIndex(0));
        let Some(menu) = first.and_then(|item| item.submenu()) else {
            return;
        };
        for item in menu.itemArray() {
            let action = item.action().map(|action| action.name().to_string_lossy());
            let words = match action.as_deref() {
                Some("orderFrontStandardAboutPanel:") => mac::AppMenuAbout,
                Some("hide:") => mac::AppMenuHide,
                Some("hideOtherApplications:") => mac::AppMenuHideOthers,
                Some("unhideAllApplications:") => mac::AppMenuShowAll,
                Some("terminate:") => mac::AppMenuQuit,
                // The system fills the menu of this one.
                _ if item.hasSubmenu() => mac::AppMenuServices,
                _ => continue,
            };
            item.setTitle(&NSString::from_str(t(words)));
        }
    }
}

/// Whether Control is held down: a click with it is the right button of whoever has one.
#[cfg(target_os = "macos")]
pub fn control_held() -> bool {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};

    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Control)
}

/// While a menu is open the system keeps hotkeys back and hands them over as it closes, so
/// the press that was to close it arrives a moment after it closed.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LATE_PRESS: Duration = Duration::from_millis(300);

/// Close the menu [`open_at_pointer`] opened. Whether that was what the press meant: there
/// was one, or it closed this moment.
#[cfg(target_os = "macos")]
pub fn close() -> bool {
    if let Some(menu) = OPEN.with_borrow(Clone::clone) {
        menu.cancelTracking();
        return true;
    }
    CLOSED
        .take()
        .is_some_and(|closed| closed.elapsed() < LATE_PRESS)
}

#[cfg(not(target_os = "macos"))]
pub fn close() -> bool {
    false
}

#[cfg(target_os = "macos")]
thread_local! {
    static OPEN: std::cell::RefCell<Option<objc2::rc::Retained<objc2_app_kit::NSMenu>>> =
        const { std::cell::RefCell::new(None) };
    static CLOSED: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
    /// What the last menu belongs to. The chosen entry may report itself after the menu
    /// closed, so it goes when the next one comes.
    static KEPT: std::cell::RefCell<Option<Box<dyn Any>>> =
        const { std::cell::RefCell::new(None) };
}

/// Open the menu at the pointer from the run loop's next turn. An open menu runs a loop of
/// its own until it closes; opened within a frame it would hold that frame.
///
/// # Safety
///
/// `menu` is the `NSMenu` of `owner`, which keeps it valid. On the main thread.
#[cfg(target_os = "macos")]
pub unsafe fn open_at_pointer(menu: *mut std::ffi::c_void, owner: Box<dyn Any>) {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSEvent, NSMenu};

    // SAFETY: the caller's promise.
    let Some(menu) = (unsafe { Retained::retain(menu.cast::<NSMenu>()) }) else {
        return;
    };
    KEPT.set(Some(owner));
    let open = block2::RcBlock::new(move || {
        OPEN.set(Some(menu.clone()));
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSEvent::mouseLocation(), None);
        OPEN.set(None);
        CLOSED.set(Some(std::time::Instant::now()));
    });
    // SAFETY: the main thread's run loop runs the block on this very thread.
    unsafe { objc2_foundation::NSRunLoop::mainRunLoop().performBlock(&open) };
}

/// # Safety
///
/// None needed: there is no menu to open.
#[cfg(not(target_os = "macos"))]
pub unsafe fn open_at_pointer(_menu: *mut std::ffi::c_void, _owner: Box<dyn Any>) {}
