//! What winit's application delegate does not answer to, added to its class.

use std::ffi::CStr;

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::MainThreadMarker;

/// Whether the delegate answers with `method` from now on. One that answers already keeps
/// its own method.
///
/// # Safety
///
/// `method` has the signature that `types` names.
pub unsafe fn add_method(selector: Sel, method: Imp, types: &CStr) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = app.delegate() else {
        return false;
    };
    let object: &AnyObject = (*delegate).as_ref();
    let class: *const AnyClass = object.class();
    // SAFETY: the class is a live one, and the caller answers for the signature.
    let added =
        unsafe { objc2::ffi::class_addMethod(class.cast_mut(), selector, method, types.as_ptr()) };
    if added.as_bool() {
        // AppKit may remember what a delegate answers to from when it was set.
        app.setDelegate(Some(&delegate));
    }
    added.as_bool()
}
