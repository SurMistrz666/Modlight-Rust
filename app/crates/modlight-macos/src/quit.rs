//! Quit from the menu bar, Cmd+Q, the Dock or a logout (`terminate:`). winit's delegate
//! has no `applicationShouldTerminate:`, so the process simply ended: an edited picture
//! or a running recording was gone without a word. While the app says it has something
//! to finish, the answer is "not now" and the window is asked to quit instead.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

static BUSY: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Say whether quitting has to go through the window.
pub fn set_busy(busy: bool) {
    BUSY.store(busy, Ordering::SeqCst);
}

pub fn busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

/// Whether the system asked the app to quit, and was told "not now", since the last call.
pub fn take_asked() -> bool {
    ASKED.swap(false, Ordering::SeqCst)
}

/// Answer the system's request to quit (once, on the main thread, when the app's delegate
/// is in place). `wake` draws the window, which reads [`take_asked`].
pub fn install(wake: impl Fn() + Send + Sync + 'static) {
    if WAKE.set(Box::new(wake)).is_err() {
        return;
    }
    #[cfg(target_os = "macos")]
    mac::install();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::atomic::Ordering;

    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::sel;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;

    /// `NSApplicationTerminateReply`.
    const CANCEL: usize = 0;
    const NOW: usize = 1;

    unsafe extern "C-unwind" fn should_terminate(
        _delegate: *mut AnyObject,
        _selector: Sel,
        _app: *mut AnyObject,
    ) -> usize {
        if !super::busy() {
            return NOW;
        }
        super::ASKED.store(true, Ordering::SeqCst);
        crate::windows::show_app_windows();
        if let Some(wake) = super::WAKE.get() {
            wake();
        }
        CANCEL
    }

    pub fn install() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(delegate) = app.delegate() else {
            return;
        };
        let object: &AnyObject = (*delegate).as_ref();
        let class: *const AnyClass = object.class();
        // SAFETY: the function has the signature the type string names (an NSUInteger from
        // self, _cmd and one object), and the class is a live one. A class that already
        // answers keeps its own method.
        let added = unsafe {
            let method = std::mem::transmute::<
                unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize,
                Imp,
            >(should_terminate);
            objc2::ffi::class_addMethod(
                class.cast_mut(),
                sel!(applicationShouldTerminate:),
                method,
                c"Q@:@".as_ptr(),
            )
        };
        if added.as_bool() {
            // AppKit may remember what a delegate answers to from when it was set.
            app.setDelegate(Some(&delegate));
        } else {
            log::warn!("Modlight: quitting cannot be held back for unsaved work");
        }
    }
}
