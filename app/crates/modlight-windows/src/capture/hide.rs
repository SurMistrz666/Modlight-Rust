//! The desktop's icons and the task bar, hidden while a picture is taken
//! (`DesktopIconManager`, `NativeMethods.SetTaskbarVisibilityIfIntersect`).
//!
//! Both are windows of Explorer, which can only be hidden for everybody: they are gone from
//! the desktop for the moment the picture takes, and come back when the value returned here
//! is dropped, whatever became of the picture.

use std::time::Duration;

use modlight_core::capture::geometry::IRect;
use modlight_core::capture::source::LeaveOut;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, IsHungAppWindow, SW_HIDE, SW_SHOWNA, ShowWindow,
};

use super::desktop::monitors;
use super::winlist::{
    class_name, foreground, is_visible, outer_rect, top_level_windows, window_rect,
};
use crate::wide::wide;

/// Windows hidden for a picture, shown again when dropped.
#[derive(Default)]
pub(super) struct Hidden(Vec<HWND>);

impl Hidden {
    /// Hide one, unless it is hidden already (it then stays so) or its program does not
    /// answer (`ShowWindow` would wait for it).
    fn hide(&mut self, hwnd: HWND) -> bool {
        // SAFETY: plain calls on a window handle, possibly stale: they then do nothing.
        let hidden = is_visible(hwnd) && unsafe { IsHungAppWindow(hwnd) } == 0;
        if hidden {
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            self.0.push(hwnd);
        }
        hidden
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        for hwnd in self.0.drain(..) {
            // SAFETY: a plain call; `SW_SHOWNA` leaves the active window active.
            unsafe { ShowWindow(hwnd, SW_SHOWNA) };
        }
    }
}

/// Hide what a picture of `area` (physical pixels) is taken without, and wait until the
/// desktop shows it.
pub(super) fn hide(leave_out: LeaveOut, area: IRect) -> Hidden {
    let mut hidden = Hidden::default();
    if leave_out.taskbar {
        // Not upstream: the bars of the other displays too, not the first one's alone.
        for bar in top_level_windows().into_iter().filter(|&w| is_task_bar(w)) {
            if outer_rect(bar).is_some_and(|r| r.intersect(&area).has_area()) {
                hidden.hide(bar);
            }
        }
    }
    let icons = leave_out.icons
        && !active_window_is_full_screen()
        && desktop_icons().is_some_and(|list| hidden.hide(list));
    if icons {
        // `Task.Delay(250)`: Explorer has to paint the wallpaper where they were.
        std::thread::sleep(Duration::from_millis(250));
    }
    if !hidden.0.is_empty() {
        // SAFETY: plain calls; each returns after a composition of the desktop.
        unsafe {
            DwmFlush();
            DwmFlush();
        }
    }
    hidden
}

fn is_task_bar(hwnd: HWND) -> bool {
    matches!(
        class_name(hwnd).as_str(),
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// `DesktopIconManager.GetDesktopListViewHandle`: the list of icons, in the desktop's own
/// window or in one of the `WorkerW` windows Explorer puts it in for some wallpapers.
fn desktop_icons() -> Option<HWND> {
    let null = std::ptr::null_mut();
    let (view, list) = (wide("SHELLDLL_DefView"), wide("SysListView32"));
    let folder = wide("FolderView");
    // SAFETY: NUL-terminated names that outlive the calls; the handles are only passed on.
    unsafe {
        let desktop = FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
        let mut def_view = null;
        if !desktop.is_null() {
            def_view = FindWindowExW(desktop, null, view.as_ptr(), std::ptr::null());
        }
        if def_view.is_null() {
            def_view = top_level_windows()
                .into_iter()
                .filter(|&w| class_name(w) == "WorkerW")
                .map(|w| FindWindowExW(w, null, view.as_ptr(), std::ptr::null()))
                .find(|v| !v.is_null())?;
        }
        let icons = FindWindowExW(def_view, null, list.as_ptr(), folder.as_ptr());
        (!icons.is_null()).then_some(icons)
    }
}

/// `CaptureHelpers.IsActiveWindowFullscreen`: the window in front covers its display, so no
/// icon shows.
fn active_window_is_full_screen() -> bool {
    let Some(hwnd) = foreground() else {
        return false;
    };
    if matches!(class_name(hwnd).as_str(), "Progman" | "WorkerW") {
        return false;
    }
    let Some(rect) = window_rect(hwnd) else {
        return false;
    };
    covers_a_display(
        rect,
        &monitors().iter().map(|m| m.bounds).collect::<Vec<_>>(),
    )
}

/// The window reaches over all of the display it is mostly on (`Screen.FromRectangle`).
fn covers_a_display(window: IRect, displays: &[IRect]) -> bool {
    let shared = |d: &&IRect| {
        let part = d.intersect(&window);
        part.width.max(0) as i64 * part.height.max(0) as i64
    };
    displays
        .iter()
        .max_by_key(shared)
        .is_some_and(|d| window.contains_rect(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_screen_window_covers_its_own_display() {
        let displays = [
            IRect::new(0, 0, 1920, 1080),
            IRect::new(1920, 0, 2560, 1440),
        ];
        assert!(covers_a_display(displays[0], &displays));
        assert!(covers_a_display(displays[1], &displays));
        // A maximised window ends at the task bar.
        assert!(!covers_a_display(IRect::new(0, 0, 1920, 1040), &displays));
        assert!(!covers_a_display(
            IRect::new(1900, 0, 1920, 1080),
            &displays
        ));
        assert!(!covers_a_display(IRect::new(10, 10, 300, 200), &[]));
    }

    /// Nothing to leave out touches no window.
    #[test]
    fn nothing_is_hidden_unasked() {
        assert!(
            hide(LeaveOut::default(), IRect::new(0, 0, 4000, 4000))
                .0
                .is_empty()
        );
    }
}
