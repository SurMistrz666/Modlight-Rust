//! The icon a screen recording has of its own (`ScreenRecordWindow._trayIcon`), beside the
//! app's in the menu bar, on Windows in the notification area: a click stops the recording,
//! or starts one that waits, and the right button (on a Mac Control and a click, too) opens a
//! menu with the toolbar's buttons.
//! The toolbar may be on another display, and while a GIF is made it is away.
//!
//! Not upstream: on a Mac the time stands beside the icon, and while the second pass runs the
//! menu says how far it is and can still abort it (upstream's is switched off then).
//!
//! What it shows is worked out in [`shown`], without an icon; only the real app has one.

use std::sync::{Mutex, MutexGuard, PoisonError};

use modlight_core::l10n::{capture as c, t};
use modlight_core::recording::RecordState;
use modlight_core::recording::session::{ControlState, RecorderControl, RecordingStatus};
use tray_icon::menu::{Menu, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::recording_ui::{RecordingAction, pause_label, start_label};
use crate::state::AppState;
use crate::tray::{ICON_SIZE, menu_label};

/// The icon's id. Its menu's entries are called `recording.stop` and so on.
const ID: &str = "recording";

/// What was asked for with the icon or its menu since the last frame.
static ASKED: Mutex<Vec<RecordingAction>> = Mutex::new(Vec::new());

/// A Mac: the menu was asked for with Control and a click.
#[cfg(target_os = "macos")]
static MENU_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn asked() -> MutexGuard<'static, Vec<RecordingAction>> {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The entries of the menu, and what their ids end with.
const ACTIONS: [(RecordingAction, &str); 4] = [
    (RecordingAction::StartStop, "stop"),
    (RecordingAction::PauseResume, "pause"),
    (RecordingAction::Restart, "restart"),
    (RecordingAction::Abort, "abort"),
];

/// A chosen entry of any menu: whether it was one of the recording's.
pub(crate) fn heard_entry(id: &str) -> bool {
    let Some(name) = id.strip_prefix(ID).and_then(|rest| rest.strip_prefix('.')) else {
        return false;
    };
    let chosen = ACTIONS.iter().find(|(_, called)| *called == name);
    asked().extend(chosen.map(|(action, _)| *action));
    true
}

/// The mouse on any icon: whether it was the recording's.
pub(crate) fn heard_icon(event: &TrayIconEvent) -> bool {
    if event.id().0 != ID {
        return false;
    }
    if let TrayIconEvent::Click {
        button,
        button_state: MouseButtonState::Up,
        ..
    } = event
    {
        match button {
            #[cfg(target_os = "macos")]
            MouseButton::Left if crate::platform::menu::control_held() => {
                MENU_WANTED.store(true, std::sync::atomic::Ordering::Relaxed)
            }
            // `OnTrayIconMouseClick`.
            MouseButton::Left => asked().push(RecordingAction::StartStop),
            #[cfg(windows)]
            MouseButton::Right => popup::show(),
            _ => {}
        }
    }
    true
}

/// What the icon looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingIcon {
    /// It waits to be started, or for the delay before the start.
    Ready,
    Recording,
    Paused,
    /// The second pass, in percent.
    Encoding(i32),
}

/// An entry of the menu; without an action it only says something.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingEntry {
    pub label: String,
    pub enabled: bool,
    pub action: Option<RecordingAction>,
}

/// What there is of a recording in the menu bar.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub icon: RecordingIcon,
    /// Beside the icon, on a Mac: the time, or the percentage.
    pub text: String,
    pub tip: String,
    pub entries: Vec<RecordingEntry>,
}

/// `ChangeState`, `ChangeStateProgress` and `UpdateUI`, as far as the tray icon goes.
/// `timer`: whether the time is wanted ("Show timer").
pub fn shown(state: &ControlState, timer: bool) -> Shown {
    let entry = |label: &str, enabled, action| RecordingEntry {
        label: label.to_string(),
        enabled,
        action,
    };
    let abort = entry(
        t(c::ScreenRecordWindow_Abort),
        true,
        Some(RecordingAction::Abort),
    );
    if state.state == RecordState::Encoding {
        let percent = state.progress.unwrap_or(0).clamp(0, 100);
        let says = format!(
            "{} {percent}%",
            t(c::ScreenRecordForm_StartRecording_Encoding___)
        );
        return Shown {
            icon: RecordingIcon::Encoding(percent),
            text: format!("{percent}%"),
            tip: format!("Modlight - {says}"),
            entries: vec![entry(&says, false, None), abort],
        };
    }
    let (icon, tip) = match state.status {
        RecordingStatus::Waiting => (
            RecordingIcon::Ready,
            c::ScreenRecordForm_StartRecording_Click_tray_icon_to_start_recording_,
        ),
        RecordingStatus::Paused => (
            RecordingIcon::Paused,
            c::ScreenRecordForm_StartRecording_Click_tray_icon_to_stop_recording_,
        ),
        _ => (
            RecordingIcon::Recording,
            c::ScreenRecordForm_StartRecording_Click_tray_icon_to_stop_recording_,
        ),
    };
    // The toolbar's clock without the hundredths.
    let clock = RecorderControl::timer_text(state);
    let seconds = clock.rsplit_once(':').map_or("", |(seconds, _)| seconds);
    let restart = matches!(
        state.status,
        RecordingStatus::Recording | RecordingStatus::Paused
    );
    Shown {
        icon,
        text: if timer { seconds } else { "" }.to_string(),
        tip: format!("Modlight - {}", t(tip)),
        entries: vec![
            entry(
                start_label(state.status).0,
                true,
                Some(RecordingAction::StartStop),
            ),
            entry(
                pause_label(state.status).0,
                true,
                Some(RecordingAction::PauseResume),
            ),
            entry(
                t(c::ScreenRecordWindow_Restart),
                restart,
                Some(RecordingAction::Restart),
            ),
            abort,
        ],
    }
}

pub struct RecordingTray {
    /// None when the system gave none; said once in the log.
    icon: Option<TrayIcon>,
    shown: Shown,
}

/// The icon as the recording is now: it comes with the recording and goes with it. What was
/// asked for with it is done.
pub fn follow(tray: &mut Option<RecordingTray>, ctx: &egui::Context, state: &mut AppState) {
    let Some(recording) = &state.captures.recording else {
        if tray.take().is_some() {
            asked().clear();
        }
        return;
    };
    let now = shown(&recording.control.snapshot(), recording.show_timer);
    #[cfg(target_os = "macos")]
    if MENU_WANTED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        let menu = menu(&now.entries);
        let native = tray_icon::menu::ContextMenu::ns_menu(&menu);
        // SAFETY: the menu goes along, and frames run on the main thread.
        unsafe { crate::platform::menu::open_at_pointer(native, Box::new(menu)) };
    }
    match tray {
        Some(tray) => tray.show(now),
        None => *tray = Some(RecordingTray::new(ctx, now)),
    }
    let actions = std::mem::take(&mut *asked());
    for action in actions {
        answer(state, action);
    }
}

/// An action of the icon's. The question before an abort is asked on the toolbar, and that is
/// away during the second pass: the entry was looked for in a menu, which has to do.
fn answer(state: &mut AppState, action: RecordingAction) {
    let encoding = state
        .captures
        .recording
        .as_ref()
        .is_some_and(|r| r.control.snapshot().state == RecordState::Encoding);
    match action {
        RecordingAction::Abort if encoding => state.recording_action(RecordingAction::ConfirmAbort),
        _ if encoding => {}
        _ => state.recording_action(action),
    }
}

fn menu(entries: &[RecordingEntry]) -> Menu {
    let menu = Menu::new();
    for entry in entries {
        let name = ACTIONS
            .iter()
            .find(|(action, _)| Some(*action) == entry.action)
            .map_or("", |(_, name)| *name);
        let item = MenuItem::with_id(
            format!("{ID}.{name}"),
            menu_label(&entry.label),
            entry.enabled,
            None,
        );
        if let Err(error) = menu.append(&item) {
            log::warn!("Modlight: the recording's menu could not be built: {error}");
        }
    }
    menu
}

impl RecordingTray {
    fn new(ctx: &egui::Context, shown: Shown) -> RecordingTray {
        crate::tray::listen(ctx);
        let builder = TrayIconBuilder::new()
            .with_id(ID)
            .with_tooltip(&shown.tip)
            // The left button is Stop.
            .with_menu_on_left_click(false);
        let builder = match icon(shown.icon) {
            Some(icon) => builder.with_icon(icon),
            None => builder,
        };
        #[cfg(not(windows))]
        let builder = builder
            .with_title(&shown.text)
            .with_menu(Box::new(menu(&shown.entries)));
        let icon = builder
            .build()
            .map_err(|error| {
                log::warn!("Modlight: the recording's icon could not be created: {error}")
            })
            .ok();
        #[cfg(target_os = "macos")]
        if let Some(item) = icon.as_ref().and_then(TrayIcon::ns_status_item) {
            crate::platform::menu::steady_digits(&item);
        }
        #[cfg(windows)]
        popup::belongs_to(icon.as_ref().map(|icon| icon.window_handle() as isize));
        #[cfg(windows)]
        popup::set(&shown.entries);
        RecordingTray { icon, shown }
    }

    fn show(&mut self, shown: Shown) {
        let was = std::mem::replace(&mut self.shown, shown);
        let Some(tray) = &self.icon else {
            return;
        };
        let now = &self.shown;
        if was.icon != now.icon
            && let Some(icon) = icon(now.icon)
            && let Err(error) = tray.set_icon_with_as_template(Some(icon), false)
        {
            log::warn!("Modlight: the recording's icon could not be changed: {error}");
        }
        if was.tip != now.tip {
            let _ = tray.set_tooltip(Some(&now.tip));
        }
        #[cfg(not(windows))]
        if was.text != now.text {
            tray.set_title(Some(&now.text));
        }
        if was.entries != now.entries {
            #[cfg(not(windows))]
            tray.set_menu(Some(Box::new(menu(&now.entries))));
            #[cfg(windows)]
            popup::set(&now.entries);
        }
    }
}

/// Windows: the menu is made as it opens, for the reason `tray::Popup` gives.
#[cfg(windows)]
mod popup {
    use std::cell::RefCell;

    use tray_icon::menu::ContextMenu;

    use super::RecordingEntry;

    thread_local! {
        /// The icon's window, which the menu belongs to, and the entries. On the main thread,
        /// where that window reports the mouse.
        static POPUP: RefCell<(isize, Vec<RecordingEntry>)> = RefCell::default();
    }

    pub fn belongs_to(window: Option<isize>) {
        POPUP.with_borrow_mut(|popup| popup.0 = window.unwrap_or(0));
    }

    pub fn set(entries: &[RecordingEntry]) {
        POPUP.with_borrow_mut(|popup| popup.1 = entries.to_vec());
    }

    /// Until an entry is chosen (muda's handler hears of it) or the menu is dismissed. Frames
    /// come meanwhile and may set other entries, so nothing stays borrowed.
    pub fn show() {
        let (window, menu) = POPUP.with_borrow(|(window, entries)| (*window, super::menu(entries)));
        if window != 0 {
            // SAFETY: the icon's window, in a message of the thread that made it.
            unsafe { menu.show_context_menu_for_hwnd(window, None) };
        }
    }
}

fn icon(icon: RecordingIcon) -> Option<Icon> {
    let image = image(icon, ICON_SIZE);
    let (w, h) = image.dimensions();
    Icon::from_rgba(image.into_raw(), w, h).ok()
}

/// Red while it records, amber while it waits, as the dot on the toolbar; both can be told
/// from a light menu bar and from a dark one.
const RED: [u8; 3] = [255, 59, 48];
const AMBER: [u8; 3] = [217, 119, 6];
/// `ChangeStateProgress`: the fill of the percentage on Windows.
const ENCODING: [u8; 4] = [140, 0, 36, 255];
/// What is left of the ring that fills up.
const TRACK: f32 = 0.3;

/// The icon's picture, `size` pixels square: a ring with what a click does in it (a square
/// for Stop, a dot for Start), or two bars for a pause. During the second pass the ring fills
/// up; Windows has no text beside it, so there it is upstream's square with the number.
pub fn image(icon: RecordingIcon, size: u32) -> image::RgbaImage {
    if let RecordingIcon::Encoding(percent) = icon
        && cfg!(windows)
    {
        return crate::tray::progress_image_in(percent, ENCODING);
    }
    let s = size as f32;
    let whole = |share: f32| (s * share).round().max(1.0);
    let middle = s / 2.0;
    let radius = middle - whole(0.06);
    let stroke = whole(0.085);
    // Half a side of the square in it, on whole pixels.
    let half = whole(0.17);
    let color = match icon {
        RecordingIcon::Recording | RecordingIcon::Encoding(_) => RED,
        RecordingIcon::Ready | RecordingIcon::Paused => AMBER,
    };
    // How much of the colour is at a point.
    let ink = |x: f32, y: f32| -> f32 {
        let (dx, dy) = (x - middle, y - middle);
        let away = dx.hypot(dy);
        if (radius - stroke..=radius).contains(&away) {
            let RecordingIcon::Encoding(percent) = icon else {
                return 1.0;
            };
            // From the top, clockwise.
            let turn = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
            return if turn * 100.0 < percent as f32 {
                1.0
            } else {
                TRACK
            };
        }
        let inside = match icon {
            RecordingIcon::Recording => dx.abs() <= half && dy.abs() <= half,
            RecordingIcon::Ready => away <= half * 1.1,
            RecordingIcon::Paused => (half / 3.0..=half).contains(&dx.abs()) && dy.abs() <= half,
            RecordingIcon::Encoding(_) => false,
        };
        if inside { 1.0 } else { 0.0 }
    };
    const SAMPLES: u32 = 4;
    image::RgbaImage::from_fn(size, size, |px, py| {
        let mut sum = 0.0;
        for sample in 0..SAMPLES * SAMPLES {
            let at = |pixel: u32, step: u32| pixel as f32 + (step as f32 + 0.5) / SAMPLES as f32;
            sum += ink(at(px, sample % SAMPLES), at(py, sample / SAMPLES));
        }
        let alpha = sum / (SAMPLES * SAMPLES) as f32;
        image::Rgba([color[0], color[1], color[2], (alpha * 255.0).round() as u8])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use modlight_core::capture::geometry::IRect;
    use modlight_core::l10n::{Language, set_thread_language};
    use modlight_core::tasks::settings::TaskSettings;

    fn control() -> std::sync::Arc<RecorderControl> {
        RecorderControl::new(IRect::new(0, 0, 640, 480), 0.0)
    }

    /// Label, whether it can be chosen, and what it does.
    fn entries(shown: &Shown) -> Vec<(&str, bool, Option<RecordingAction>)> {
        shown
            .entries
            .iter()
            .map(|e| (e.label.as_str(), e.enabled, e.action))
            .collect()
    }

    /// The recording had no icon: with the toolbar out of reach, or away during the second
    /// pass, only the hotkeys stopped it.
    #[test]
    fn the_icon_says_what_a_click_does() {
        set_thread_language(Some(Language::English));
        use RecordingAction::{Abort, PauseResume, Restart, StartStop};
        let control = control();

        let waiting = shown(&control.snapshot(), true);
        assert_eq!(waiting.icon, RecordingIcon::Ready);
        assert_eq!(waiting.tip, "Modlight - Click to start recording.");
        assert_eq!(
            entries(&waiting),
            [
                ("Start", true, Some(StartStop)),
                ("Resume", true, Some(PauseResume)),
                ("Restart", false, Some(Restart)),
                ("Abort", true, Some(Abort)),
            ]
        );

        control.change_state(RecordState::AfterStart);
        control.change_state(RecordState::AfterRecordingStart);
        let recording = shown(&control.snapshot(), true);
        assert_eq!(recording.icon, RecordingIcon::Recording);
        assert_eq!(recording.text, "00:00");
        assert_eq!(recording.tip, "Modlight - Click to stop recording.");
        assert_eq!(
            entries(&recording),
            [
                ("Stop", true, Some(StartStop)),
                ("Pause", true, Some(PauseResume)),
                ("Restart", true, Some(Restart)),
                ("Abort", true, Some(Abort)),
            ]
        );
        // "Show timer" is off.
        assert_eq!(shown(&control.snapshot(), false).text, "");

        control.pause_resume();
        let paused = shown(&control.snapshot(), true);
        assert_eq!(paused.icon, RecordingIcon::Paused);
        assert_eq!(paused.entries[1].label, "Resume");

        // Stopped, and its file is being finished: nothing starts now.
        control.start_stop();
        let stopped = shown(&control.snapshot(), true);
        assert_eq!(stopped.icon, RecordingIcon::Recording);
        assert_eq!(stopped.entries[0].label, "Stop");
        set_thread_language(None);
    }

    #[test]
    fn the_second_pass_says_how_far_it_is() {
        set_thread_language(Some(Language::Polish));
        let mut state = control().snapshot();
        state.state = RecordState::Encoding;
        state.status = RecordingStatus::Stopped;
        assert_eq!(shown(&state, true).icon, RecordingIcon::Encoding(0));
        state.progress = Some(42);
        // "Show timer" is about the clock.
        let now = shown(&state, false);
        assert_eq!(now.icon, RecordingIcon::Encoding(42));
        assert_eq!(now.text, "42%");
        assert_eq!(now.tip, "Modlight - Enkodowanie... 42%");
        assert_eq!(
            entries(&now),
            [
                ("Enkodowanie... 42%", false, None),
                ("Przerwij", true, Some(RecordingAction::Abort)),
            ]
        );
        set_thread_language(None);
    }

    /// The question before an abort stands on the toolbar, which is away in the second pass:
    /// asked there, "Abort" of the menu did nothing anybody could see.
    #[test]
    fn an_abort_from_the_menu_asks_only_where_it_can_be_answered() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        for encoding in [false, true] {
            let control = control();
            let mut recording = crate::recording_ui::Recording::for_qa(
                control.clone(),
                TaskSettings::default(),
                false,
            );
            recording.ask_on_abort = true;
            state.captures.recording = Some(recording);
            if encoding {
                control.change_state(RecordState::Encoding);
            }
            answer(&mut state, RecordingAction::Abort);
            let asks = state.captures.recording.as_ref().unwrap().confirming_abort;
            assert_eq!((asks, control.is_aborted()), (!encoding, encoding));
        }
    }

    /// The menus and the icons of the whole app report to one handler.
    #[test]
    fn the_entries_of_the_recordings_menu_are_told_from_the_apps() {
        assert!(!heard_entry("exit"));
        assert!(!heard_entry("w12.3"));
        assert!(asked().is_empty());
        for (action, name) in ACTIONS {
            assert!(heard_entry(&format!("recording.{name}")));
            assert_eq!(std::mem::take(&mut *asked()), [action]);
        }
        // The line with the percentage does nothing.
        assert!(heard_entry("recording."));
        assert!(asked().is_empty());
    }

    #[test]
    fn the_pictures_are_told_apart() {
        let size = 36;
        let middle = |icon| image(icon, size).get_pixel(size / 2, size / 2).0;
        assert_eq!(middle(RecordingIcon::Recording), [255, 59, 48, 255]);
        assert_eq!(middle(RecordingIcon::Ready), [217, 119, 6, 255]);
        // Between the bars.
        assert_eq!(middle(RecordingIcon::Paused)[3], 0);
        let square = image(RecordingIcon::Recording, size);
        // The square has sharp edges, and the corners of the picture are empty.
        assert_eq!(square.get_pixel(12, 18).0[3], 255);
        assert_eq!(square.get_pixel(11, 18).0[3], 0);
        assert_eq!(square.get_pixel(0, 0).0[3], 0);
        if !cfg!(windows) {
            let half = image(RecordingIcon::Encoding(50), size);
            let (right, left) = (half.get_pixel(32, 18).0[3], half.get_pixel(3, 18).0[3]);
            assert_eq!((right, left), (255, 77), "it fills up clockwise");
        }
    }
}
