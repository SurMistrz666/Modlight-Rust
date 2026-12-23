//! A menu at the pointer that no click opened (`MainWindow.ShowTrayMenu`): the menu bar
//! extra's own, asked for by a hotkey.

use std::any::Any;
use std::time::Duration;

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
