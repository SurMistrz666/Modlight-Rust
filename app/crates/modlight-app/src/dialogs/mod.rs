//! The secondary windows of My space and the message box: prompt, folder delete, link
//! settings, duplicates, confirm. Each is a state struct plus a `ui` function that draws
//! it filling its window and returns what the person decided.

pub mod after_capture;
pub mod after_upload;
pub mod already_there;
pub mod auto_capture;
pub mod before_upload;
pub mod chrome;
pub mod clipboard_upload;
pub mod confirm;
pub mod drop_window;
pub mod duplicates;
pub mod file_exists;
pub mod folder_delete;
pub mod link_settings;
pub mod message;
pub mod paste;
pub mod prompt;
pub mod quick_task_editor;
pub mod quick_task_menu;
pub mod shorten_url;
pub mod text_upload;
pub mod upload_confirm;
pub mod upload_file;
pub mod uploader_question;
pub mod url_upload;

use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::notification::Notification;
use crate::settings::SettingsWindow;
use crate::signin::SignInWindow;
use crate::theme::Colors;

/// Which secondary windows are open.
#[derive(Default)]
pub struct Windows {
    pub sign_in: Option<SignInWindow>,
    pub settings: Option<SettingsWindow>,
    /// One hotkey's settings, in the same shell (`SettingsWindow(TaskSettings)`).
    pub hotkey_task: Option<SettingsWindow>,
    pub prompt: Option<prompt::Prompt>,
    pub folder_delete: Option<folder_delete::FolderDelete>,
    pub link_settings: Option<link_settings::LinkSettings>,
    pub duplicates: Option<duplicates::Duplicates>,
    pub confirm: Option<confirm::Confirm>,
    /// Questions asked while `confirm` was up, shown after it in turn
    /// (`AppState::ask_confirm`).
    pub confirm_waiting: std::collections::VecDeque<confirm::Confirm>,
    pub notification: Option<Notification>,
    /// How many notices were called for: one whose picture took longer to read than the
    /// next one's comes too late.
    pub notices: u64,
    pub about: Option<crate::about_window::AboutWindow>,
    pub debug_log: Option<crate::about_window::DebugLogWindow>,
    pub first_run: Option<crate::first_run::FirstRunWindow>,
    /// The image editor's windows (phase 4).
    pub editors: crate::editor_window::EditorWindows,
}

impl Windows {
    /// Shows a notice, or none: instead of the one on the screen and of one that is still
    /// being made.
    pub fn set_notice(&mut self, notice: Option<Notification>) {
        self.notices += 1;
        self.notification = notice;
    }

    /// A dialog that blocks the main window (`ShowDialog(owner)`).
    pub fn modal_open(&self) -> bool {
        self.prompt.is_some()
            || self.folder_delete.is_some()
            || self.link_settings.is_some()
            || self.duplicates.is_some()
            || self.confirm.is_some()
    }
}

/// The footer bar every dialog ends with: toolbar fill, a rule on top, 14,12 padding.
pub fn footer(ui: &mut Ui, colors: &Colors, height: f32) -> Rect {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, colors.background_toolbar());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(1.0, colors.border()),
    );
    rect
}

/// The footer bar at an exact place, for dialogs laid out by hand.
pub fn footer_at(ui: &Ui, colors: &Colors, rect: Rect) -> Rect {
    ui.painter()
        .rect_filled(rect, 0.0, colors.background_toolbar());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.top() + 0.5,
        Stroke::new(1.0, colors.border()),
    );
    rect
}

/// Fill the whole window with the main background.
pub fn background(ui: &Ui, colors: &Colors) {
    let rect = ui.max_rect();
    ui.painter()
        .rect_filled(rect.expand(1.0), 0.0, colors.background_main());
}

/// A content area inset by Avalonia margins (left, top, right, bottom).
pub fn inset(rect: Rect, left: f32, top: f32, right: f32, bottom: f32) -> Rect {
    Rect::from_min_max(
        pos2(rect.left() + left, rect.top() + top),
        pos2(rect.right() - right, rect.bottom() - bottom),
    )
}

/// A warning in words. The yellow of the icon cannot be read on a light page.
pub fn warning_text(colors: &Colors) -> Color32 {
    if colors.dark {
        WARNING_COLOR
    } else {
        Color32::from_rgb(0xB4, 0x53, 0x09)
    }
}

/// An error in words, darker on a light page for the same reason.
pub fn error_text(colors: &Colors) -> Color32 {
    if colors.dark {
        ERROR_COLOR
    } else {
        Color32::from_rgb(0xB9, 0x1C, 0x1C)
    }
}

/// The yellow and red of the message box icons (`MessageBoxWindow`).
pub const WARNING_COLOR: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
pub const ERROR_COLOR: Color32 = Color32::from_rgb(0xEF, 0x44, 0x44);
