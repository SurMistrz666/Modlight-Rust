//! Files opened with the app: Finder's "Open With", a double click on a file of the app's own
//! kinds, a file dropped on the Dock icon, `open -a Modlight file` (`application:openURLs:`).
//! winit's delegate does not have it, and the system then says that the app cannot open such
//! files.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// The files opened since the last call.
pub fn take() -> Vec<PathBuf> {
    std::mem::take(&mut *OPENED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// What draws the window, which reads [`take`].
pub fn set_waker(wake: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(wake));
}

/// Take what the system hands over: once, on the main thread, when the app's delegate is in
/// place and the app does not run yet. A file the app is started with comes before its first
/// window does.
pub fn install() {
    #[cfg(target_os = "macos")]
    mac::install();
}

fn opened(files: Vec<PathBuf>) {
    log::info!("Opened with the app: {} file(s)", files.len());
    OPENED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend(files);
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::runtime::{AnyObject, Imp, Sel};
    use objc2::sel;
    use objc2_foundation::{NSArray, NSURL};

    unsafe extern "C-unwind" fn open_urls(
        _delegate: *mut AnyObject,
        _selector: Sel,
        _app: *mut AnyObject,
        urls: *mut NSArray<NSURL>,
    ) {
        // SAFETY: AppKit gives an array of URLs, alive for the call.
        let Some(urls) = (unsafe { urls.as_ref() }) else {
            return;
        };
        let files = urls.iter().filter(|url| url.isFileURL());
        super::opened(
            files
                .filter_map(|url| url.path())
                .map(|path| path.to_string().into())
                .collect(),
        );
    }

    pub fn install() {
        // SAFETY: the function has the signature the type string names: nothing, from self,
        // _cmd and two objects.
        let added = unsafe {
            let method = std::mem::transmute::<
                unsafe extern "C-unwind" fn(
                    *mut AnyObject,
                    Sel,
                    *mut AnyObject,
                    *mut NSArray<NSURL>,
                ),
                Imp,
            >(open_urls);
            crate::delegate::add_method(sel!(application:openURLs:), method, c"v@:@@")
        };
        if !added {
            log::warn!("Modlight: files cannot be opened from Finder");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use objc2_foundation::NSString;

        #[test]
        fn files_are_taken_and_addresses_are_not() {
            let file = NSURL::fileURLWithPath(&NSString::from_str("/tmp/photo 1.png"));
            let page = NSURL::URLWithString(&NSString::from_str("https://files.example.com/a.png"));
            let urls = NSArray::from_retained_slice(&[file, page.unwrap()]);
            let urls = objc2::rc::Retained::as_ptr(&urls).cast_mut();
            let nobody = std::ptr::null_mut();
            // SAFETY: the two first are not looked at, the array is alive.
            unsafe { open_urls(nobody, sel!(application:openURLs:), nobody, urls) };
            assert_eq!(
                crate::open::take(),
                [std::path::PathBuf::from("/tmp/photo 1.png")]
            );
            assert!(crate::open::take().is_empty());
        }
    }
}
