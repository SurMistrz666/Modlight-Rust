//! The few things the window asks of Windows itself, beside `modlight-windows`: the
//! parent's console for a GUI program started from one, the taskbar button's progress
//! (`TaskbarManager`), the tray icon's double-click time and whether ShareX is running
//! (`HotkeyProblemViewModel`). (App updates replace the program's files through a helper
//! script: `modlight_core::update::install`.)

use std::os::windows::ffi::OsStrExt;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{ITaskbarList3, TBPF_NOPROGRESS, TaskbarList};
use windows::core::PCWSTR;

/// A NUL-terminated UTF-16 copy of `text`.
fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// A Windows GUI program has no console of its own. Started from one (`--qa-shot`,
/// `--help`), it writes into its parent's, unless its output already goes somewhere
/// (a pipe or a file).
pub fn attach_parent_console() {
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain Win32 calls without pointers.
    unsafe {
        let redirected = GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| !h.is_invalid());
        if !redirected {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// The native handle of the window eframe made, when there is one (none headlessly).
pub fn window_handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// `TaskbarManager`: the average progress on the taskbar button (`SetProgressValue`), or
/// none (`SetProgressState(NoProgress)`), through `ITaskbarList3`.
pub struct TaskbarProgress {
    hwnd: isize,
    list: Option<ITaskbarList3>,
    /// The list could not be made (no shell): stop asking.
    unavailable: bool,
    /// What the button shows now: a percentage, or nothing.
    shown: Option<i32>,
}

impl TaskbarProgress {
    pub fn new(hwnd: isize) -> TaskbarProgress {
        TaskbarProgress {
            hwnd,
            list: None,
            unavailable: false,
            shown: None,
        }
    }

    fn list(&mut self) -> Option<&ITaskbarList3> {
        if self.list.is_none() && !self.unavailable {
            // SAFETY: COM is initialised on the UI thread (winit's OLE drag and drop).
            let made: windows::core::Result<ITaskbarList3> = unsafe {
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    .and_then(|list: ITaskbarList3| list.HrInit().map(|()| list))
            };
            match made {
                Ok(list) => self.list = Some(list),
                Err(error) => {
                    log::warn!("Modlight: the taskbar progress is not available: {error}");
                    self.unavailable = true;
                }
            }
        }
        self.list.as_ref()
    }

    /// Show `progress` (0 to 100) on the button, or take the progress off (`None`).
    pub fn show(&mut self, progress: Option<i32>) {
        if progress == self.shown {
            return;
        }
        let hwnd = HWND(self.hwnd as *mut core::ffi::c_void);
        let Some(list) = self.list() else {
            return;
        };
        // SAFETY: the handle is the app's own main window, alive for the app's lifetime.
        let result = unsafe {
            match progress {
                Some(value) => list.SetProgressValue(hwnd, value.clamp(0, 100) as u64, 100),
                None => list.SetProgressState(hwnd, TBPF_NOPROGRESS),
            }
        };
        if let Err(error) = result {
            log::warn!("Modlight: the taskbar progress could not be set: {error}");
        }
        self.shown = progress;
    }
}

/// `SystemInformation.DoubleClickTime`.
pub fn double_click_time() -> Duration {
    // SAFETY: no arguments.
    let ms = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    Duration::from_millis(u64::from(ms.clamp(100, 5000)))
}

/// Run `what` from the message loop, outside the frame that asks for it: an open menu runs
/// a loop of its own, and no frame comes while another one is being drawn.
pub fn soon(what: fn()) {
    use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
    thread_local! {
        static WAITING: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    }
    unsafe extern "system" fn now(_: HWND, _: u32, id: usize, _: u32) {
        // SAFETY: the timer that is calling, which belongs to no window.
        let _ = unsafe { KillTimer(None, id) };
        if let Some(what) = WAITING.take() {
            what();
        }
    }
    WAITING.set(Some(what));
    // SAFETY: a timer of this thread without a window; `now` lives as long as the program.
    unsafe { SetTimer(None, 0, 0, Some(now)) };
}

/// Close the menu this thread has open.
pub fn end_menu() {
    // SAFETY: no arguments.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::EndMenu() };
}

/// `HotkeyProblemViewModel.IsShareXRunning`: ShareX's single-instance mutex exists.
pub fn sharex_running() -> bool {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let name = wide(std::ffi::OsStr::new("82E6AC09-0FEF-4390-AD9F-0DD3F5561EFC"));
    // SAFETY: `name` is NUL-terminated and outlives the call.
    mutex_exists(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) })
}

/// Whether `OpenMutexW`'s answer says the mutex is there; what it opened is closed. A
/// mutex this process may not open (one of a ShareX running as administrator) is there
/// too, as upstream's `UnauthorizedAccessException` branch says: existing is the whole
/// question.
fn mutex_exists(opened: windows::core::Result<windows::Win32::Foundation::HANDLE>) -> bool {
    use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
    match opened {
        Ok(handle) => {
            // SAFETY: the handle OpenMutexW just gave, closed once.
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        Err(error) => error.code() == ERROR_ACCESS_DENIED.to_hresult(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mutex_this_process_may_not_open_still_says_sharex_runs() {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
        // `IsShareXRunning`'s `UnauthorizedAccessException` branch: a ShareX running as
        // administrator holds a mutex this process may not open, and it runs.
        let denied = windows::core::Error::from_hresult(ERROR_ACCESS_DENIED.to_hresult());
        assert!(mutex_exists(Err(denied)));
        let missing = windows::core::Error::from_hresult(ERROR_FILE_NOT_FOUND.to_hresult());
        assert!(!mutex_exists(Err(missing)));
        // Whatever this machine runs, asking answers.
        let _ = sharex_running();
    }
}
