//! The system's own "quit" against a real `NSApplication` (no window, no Dock icon): held
//! back while something is unfinished, let through otherwise.

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::{AtomicU32, Ordering};

    use modlight_macos::quit;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate};
    use objc2_foundation::MainThreadMarker;

    define_class!(
        // Like winit's: a delegate with nothing to say about quitting.
        // SAFETY: NSObject has no subclassing requirements; no `Drop`.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ModlightQuitTestDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl NSApplicationDelegate for Delegate {}
    );

    static WOKEN: AtomicU32 = AtomicU32::new(0);

    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    // SAFETY: plain `init` of an NSObject subclass without instance variables.
    let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(mtm), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    quit::install(|| {
        WOKEN.fetch_add(1, Ordering::SeqCst);
    });

    quit::set_busy(true);
    app.terminate(None);
    // Still here: held back, and the window was told.
    assert!(quit::take_asked());
    assert!(!quit::take_asked());
    assert_eq!(WOKEN.load(Ordering::SeqCst), 1);
    println!("held back while busy");

    quit::set_busy(false);
    // Ends the process with success.
    app.terminate(None);
    panic!("the app did not quit with nothing left to do");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
