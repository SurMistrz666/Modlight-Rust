//! Signing out of Windows, a restart and a shutdown. The system asks every window first
//! (`WM_QUERYENDSESSION`), and upstream's lets it go on: an edited picture and a running
//! recording were gone without a word. While the app says it has something to finish, the
//! answer is "not now", with the reason for the screen Windows then shows, and the window
//! is asked to quit: it asks about the picture or ends the recording, and closes. A
//! person who has Windows go on all the same still keeps the recording (`WM_ENDSESSION`).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_ENDSESSION, WM_QUERYENDSESSION};

use crate::wide::wide;

static BUSY: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// "MQ": this subclass among the ones a window may have.
const SUBCLASS: usize = 0x4d51;

/// What the app does when the session is about to end.
pub struct Hooks {
    /// Why Windows has to wait, in the app's language (up to 256 characters are shown).
    pub reason: Box<dyn Fn() -> String + Send + Sync>,
    /// Draw the window, which reads [`take_asked`].
    pub wake: Box<dyn Fn() + Send + Sync>,
    /// The session ends now: whatever a few seconds can still save.
    pub last: Box<dyn Fn() + Send + Sync>,
}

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

/// Answer the system's request to quit at the main window (once, on its own thread).
pub fn install(window: isize, hooks: Hooks) {
    if HOOKS.set(hooks).is_err() {
        return;
    }
    // SAFETY: the app's own window, on the thread that made it; the procedure is a
    // function of this program and stays for as long as the window does.
    let installed = unsafe { SetWindowSubclass(window as HWND, Some(procedure), SUBCLASS, 0) };
    if installed == 0 {
        log::warn!("Modlight: a sign-out cannot be held back for unsaved work");
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    let hooks = HOOKS.get();
    match (message, hooks) {
        (WM_QUERYENDSESSION, Some(hooks)) if busy() => {
            let reason = wide((hooks.reason)());
            // SAFETY: the window this message is for; the text is NUL-terminated and
            // copied by the call.
            unsafe { ShutdownBlockReasonCreate(window, reason.as_ptr()) };
            ASKED.store(true, Ordering::SeqCst);
            crate::windows::show_app_windows();
            (hooks.wake)();
            return 0;
        }
        (WM_ENDSESSION, Some(hooks)) => {
            // SAFETY: as above; without a reason set there is nothing to take back.
            unsafe { ShutdownBlockReasonDestroy(window) };
            if wparam != 0 {
                (hooks.last)();
            }
        }
        _ => {}
    }
    // SAFETY: the message as it came, to the window's other procedures.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}
