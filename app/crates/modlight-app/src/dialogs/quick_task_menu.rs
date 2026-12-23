//! The quick task menu (`QuickTaskMenu`): a menu at the pointer offering "Continue",
//! the presets of `QuickTaskPresets` (`QuickTaskInfo`), "Edit this menu..." and "Cancel".
//! Upstream opens a context menu on a one-pixel window at the pointer; here the menu is
//! its own small window there.

use egui::{Pos2, Rect, Ui, Vec2};
use modlight_core::config::AppConfig;
use modlight_core::icons;
use modlight_core::l10n::{Key, port, s, t};
use modlight_core::tasks::settings::{AfterCaptureTasks, AfterUploadTasks, FlagNames};
use serde_json::Value;

use crate::commands::Command;
use crate::menus::Entry;
use crate::theme::Colors;

/// `QuickTaskInfo`.
#[derive(Clone, Debug, PartialEq)]
pub struct QuickTaskInfo {
    pub name: Option<String>,
    pub after_capture: AfterCaptureTasks,
    pub after_upload: AfterUploadTasks,
}

/// The names of upstream's own presets, which it shows in English in every language, and
/// what they are called here. The settings file keeps the English ones.
const NAMES: [(&str, Key); 8] = [
    ("Save, Upload, Copy URL", port::QuickTask_SaveUploadCopyUrl),
    ("Save, Copy image", port::QuickTask_SaveCopyImage),
    ("Save, Copy image file", port::QuickTask_SaveCopyFile),
    (
        "Annotate, Save, Upload, Copy URL",
        port::QuickTask_AnnotateSaveUploadCopyUrl,
    ),
    ("Upload, Copy URL", port::QuickTask_UploadCopyUrl),
    ("Save", port::QuickTask_Save),
    ("Copy image", port::QuickTask_CopyImage),
    ("Annotate", port::QuickTask_Annotate),
];

impl QuickTaskInfo {
    fn new(
        name: &str,
        after_capture: AfterCaptureTasks,
        after_upload: AfterUploadTasks,
    ) -> QuickTaskInfo {
        QuickTaskInfo {
            name: Some(name.to_string()),
            after_capture,
            after_upload,
        }
    }

    /// `IsValid`: an entry without tasks is a separator.
    pub fn is_valid(&self) -> bool {
        self.after_capture != AfterCaptureTasks::None
    }

    /// The preset's name in the app's language, empty when it has none.
    pub fn shown_name(&self) -> &str {
        let name = self.name.as_deref().unwrap_or_default();
        NAMES
            .iter()
            .find(|(stored, _)| *stored == name)
            .map_or(name, |(_, key)| t(*key))
    }

    /// The name to keep for one typed into the editor: [`Self::shown_name`] the other way,
    /// so that a preset opened and saved again still follows the language.
    pub fn stored_name(typed: &str) -> String {
        NAMES
            .iter()
            .find(|(_, key)| t(*key) == typed)
            .map_or(typed, |(stored, _)| *stored)
            .to_string()
    }

    /// `ToString`: the name, or the tasks' texts.
    pub fn text(&self) -> String {
        let name = self.shown_name();
        if !name.is_empty() {
            return name.to_string();
        }
        let capture: Vec<&str> = crate::dialogs::after_capture::after_capture_options()
            .into_iter()
            .filter(|(task, _)| self.after_capture.has(*task))
            .map(|(_, label)| label)
            .collect();
        let mut result = capture.join(", ");
        if self.after_capture.has(AfterCaptureTasks::UploadImageToHost) {
            let upload: Vec<&str> = crate::dialogs::after_capture::after_upload_options()
                .into_iter()
                .filter(|(task, _)| self.after_upload.has(*task))
                .map(|(_, label)| label)
                .collect();
            if !upload.is_empty() {
                result.push_str(", ");
                result.push_str(&upload.join(", "));
            }
        }
        result
    }

    /// `DefaultPresets`.
    pub fn defaults() -> Vec<QuickTaskInfo> {
        use AfterCaptureTasks as C;
        use AfterUploadTasks as U;
        vec![
            QuickTaskInfo::new(
                "Save, Upload, Copy URL",
                C::SaveImageToFile.with(C::UploadImageToHost),
                U::CopyURLToClipboard,
            ),
            QuickTaskInfo::new(
                "Save, Copy image",
                C::SaveImageToFile.with(C::CopyImageToClipboard),
                U::None,
            ),
            QuickTaskInfo::new(
                "Save, Copy image file",
                C::SaveImageToFile.with(C::CopyFileToClipboard),
                U::None,
            ),
            QuickTaskInfo::new(
                "Annotate, Save, Upload, Copy URL",
                C::AnnotateImage
                    .with(C::SaveImageToFile)
                    .with(C::UploadImageToHost),
                U::CopyURLToClipboard,
            ),
            QuickTaskInfo {
                name: None,
                after_capture: C::None,
                after_upload: U::None,
            },
            QuickTaskInfo::new(
                "Upload, Copy URL",
                C::UploadImageToHost,
                U::CopyURLToClipboard,
            ),
            QuickTaskInfo::new("Save", C::SaveImageToFile, U::None),
            QuickTaskInfo::new("Copy image", C::CopyImageToClipboard, U::None),
            QuickTaskInfo::new("Annotate", C::AnnotateImage, U::None),
        ]
    }

    /// `Settings.QuickTaskPresets`, upstream's defaults when the file has none.
    pub fn presets(config: &AppConfig) -> Vec<QuickTaskInfo> {
        match config.get("QuickTaskPresets") {
            Some(Value::Array(list)) => list
                .iter()
                .map(|item| QuickTaskInfo {
                    name: item.get("Name").and_then(Value::as_str).map(str::to_string),
                    after_capture: item
                        .get("AfterCaptureTasks")
                        .and_then(AfterCaptureTasks::parse_value)
                        .unwrap_or_default(),
                    after_upload: item
                        .get("AfterUploadTasks")
                        .and_then(AfterUploadTasks::parse_value)
                        .unwrap_or_default(),
                })
                .collect(),
            _ => QuickTaskInfo::defaults(),
        }
    }
}

/// What the menu answered: `None` closed, `Some(None)` "Continue", `Some(Some(..))` a preset.
pub type QuickChoice = Option<Option<(AfterCaptureTasks, AfterUploadTasks)>>;

pub struct QuickTaskMenu {
    pub presets: Vec<QuickTaskInfo>,
    /// Where the pointer was when the menu opened (desktop points).
    pub at: Option<Pos2>,
    /// The working area of the screen the pointer was on.
    pub screen: Option<Rect>,
    /// The menu's window has had the keyboard focus: only from then on does losing it
    /// close the menu.
    pub had_focus: bool,
}

impl QuickTaskMenu {
    pub fn new(config: &AppConfig) -> QuickTaskMenu {
        QuickTaskMenu {
            presets: QuickTaskInfo::presets(config),
            at: None,
            screen: None,
            had_focus: false,
        }
    }

    /// Where the menu's window goes: from ten points above and to the left of the pointer
    /// down and to the right, and to the other side of the pointer where the screen ends,
    /// as the system does with the context menu upstream opens.
    pub fn position(&self, size: Vec2) -> Pos2 {
        const OVER: f32 = 10.0;
        let at = self.at.unwrap_or_default();
        let Some(screen) = self.screen else {
            return at - Vec2::splat(OVER);
        };
        let along = |at: f32, size: f32, from: f32, to: f32| {
            let start = at - OVER;
            let start = if start + size > to {
                at + OVER - size
            } else {
                start
            };
            start.min(to - size).max(from)
        };
        Pos2::new(
            along(at.x, size.x, screen.left(), screen.right()),
            along(at.y, size.y, screen.top(), screen.bottom()),
        )
    }

    /// Whether the menu's window lost the focus (`focused` as the window reports it each
    /// frame), which closes the menu as a click elsewhere closes upstream's. A window
    /// made while another app is in front (a hotkey capture) is not focused in its first
    /// frames, before the focus it asks for (`placementWindow.Activate()`) arrives: that is
    /// no loss.
    pub fn focus_lost(&mut self, focused: Option<bool>) -> bool {
        if focused == Some(true) {
            self.had_focus = true;
            return false;
        }
        self.had_focus && focused == Some(false)
    }

    /// The entries of `ShowMenuCore`. The commands are placeholders the window reads by
    /// position: index 0 continue, 1..=n presets, then edit and cancel.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries = vec![
            Entry::item(
                t(s::QuickTaskMenu_ShowMenu_Continue),
                icons::CIRCLE_PLAY,
                Command::QuickTask(0),
            ),
            Entry::Separator,
        ];
        if !self.presets.is_empty() {
            for (index, preset) in self.presets.iter().enumerate() {
                if preset.is_valid() {
                    entries.push(Entry::Item {
                        label: preset.text(),
                        icon: None,
                        enabled: true,
                        toggle: crate::menus::Toggle::None,
                        command: Some(Command::QuickTask(index + 1)),
                    });
                } else {
                    entries.push(Entry::Separator);
                }
            }
            entries.push(Entry::Separator);
        }
        entries.push(Entry::item(
            t(s::QuickTaskMenu_ShowMenu_Edit_this_menu___),
            icons::PENCIL,
            Command::QuickTask(usize::MAX - 1),
        ));
        entries.push(Entry::Separator);
        entries.push(Entry::item(
            t(s::QuickTaskMenu_ShowMenu_Cancel),
            icons::X,
            Command::QuickTask(usize::MAX),
        ));
        entries
    }

    /// Draw the menu; returns the command of the entry clicked.
    pub fn ui(&self, ui: &mut Ui, colors: &Colors) -> (Option<Command>, egui::Rect) {
        let entries = self.entries();
        let response =
            crate::menus::frame(colors).show(ui, |ui| crate::menus::rows(ui, colors, &entries));
        (response.inner, response.response.rect)
    }

    /// What a `Command::QuickTask(index)` means.
    pub fn choice(&self, index: usize) -> Option<QuickChoice> {
        match index {
            0 => Some(Some(None)),
            i if i == usize::MAX => Some(None),
            i if i == usize::MAX - 1 => None,
            i => self
                .presets
                .get(i - 1)
                .map(|p| Some(Some((p.after_capture, p.after_upload)))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use modlight_core::l10n::{Language, helpers as h, set_thread_language};

    #[test]
    fn presets_read_from_the_settings_or_the_defaults() {
        set_thread_language(Some(Language::English));
        let mut config = AppConfig::in_memory();
        let presets = QuickTaskInfo::presets(&config);
        assert_eq!(presets.len(), 9);
        assert!(!presets[4].is_valid());
        config.set(
            "QuickTaskPresets",
            serde_json::json!([{ "AfterCaptureTasks": "SaveImageToFile, UploadImageToHost", "AfterUploadTasks": "CopyURLToClipboard" }]),
        );
        let presets = QuickTaskInfo::presets(&config);
        assert_eq!(presets.len(), 1);
        let text = presets[0].text();
        assert!(text.contains(t(h::AfterCaptureTasks_SaveImageToFile)));
        assert!(text.contains(t(h::AfterUploadTasks_CopyURLToClipboard)));
        let menu = QuickTaskMenu {
            presets,
            at: None,
            screen: None,
            had_focus: false,
        };
        assert_eq!(menu.choice(0), Some(Some(None)));
        assert_eq!(menu.choice(usize::MAX), Some(None));
        assert_eq!(menu.choice(usize::MAX - 1), None);
        assert!(matches!(menu.choice(1), Some(Some(Some(_)))));
        set_thread_language(None);
    }

    /// Upstream's presets have English names whatever the language. They are shown in the
    /// app's, and saving one unchanged keeps the name in the settings file as it was.
    #[test]
    fn the_presets_are_named_in_the_language_of_the_app() {
        set_thread_language(Some(Language::Polish));
        let shown: Vec<String> = QuickTaskInfo::defaults()
            .iter()
            .filter(|preset| preset.is_valid())
            .map(QuickTaskInfo::text)
            .collect();
        assert_eq!(shown.len(), NAMES.len());
        for (preset, text) in QuickTaskInfo::defaults()
            .iter()
            .filter(|preset| preset.is_valid())
            .zip(&shown)
        {
            assert_ne!(preset.name.as_ref(), Some(text));
            assert_eq!(Some(QuickTaskInfo::stored_name(text)), preset.name);
        }
        let own = QuickTaskInfo::new("Do bloga", AfterCaptureTasks::None, AfterUploadTasks::None);
        assert_eq!(own.text(), "Do bloga");
        assert_eq!(QuickTaskInfo::stored_name("Do bloga"), "Do bloga");
        set_thread_language(None);
    }

    /// The menu opens after a capture, often with the pointer where the dragged region
    /// ended, near the right or the lower edge: it used to go on beyond the screen, with
    /// the presets out of reach.
    #[test]
    fn the_menu_stays_on_the_screen() {
        let mut menu = QuickTaskMenu::new(&AppConfig::in_memory());
        let size = Vec2::new(300.0, 340.0);
        let screen = Rect::from_min_max(Pos2::new(1440.0, 25.0), Pos2::new(2720.0, 700.0));
        menu.screen = Some(screen);
        let mut placed = |x: f32, y: f32| {
            menu.at = Some(Pos2::new(x, y));
            Rect::from_min_size(menu.position(size), size)
        };
        assert_eq!(placed(1800.0, 200.0).min, Pos2::new(1790.0, 190.0));
        // By the edges it opens to the other side, the pointer still over its corner.
        assert_eq!(placed(2700.0, 650.0).max, Pos2::new(2710.0, 660.0));
        // Neither side has the room, or the pointer is over the Dock.
        for (x, y) in [
            (1440.0, 0.0),
            (2719.0, 719.0),
            (2000.0, 350.0),
            (1500.0, 699.0),
        ] {
            assert!(screen.contains_rect(placed(x, y)), "{x}, {y}");
        }
    }

    /// A menu opened by a hotkey while another app is in front starts in a window that is
    /// not focused yet (a Mac makes a new window key only in the active app): that must not
    /// close it, or the capture it holds is dropped before anybody saw the menu. Once it had
    /// the focus, losing it closes the menu as before.
    #[test]
    fn the_menu_stays_until_it_had_the_focus_and_lost_it() {
        let mut menu = QuickTaskMenu::new(&AppConfig::in_memory());
        assert!(
            !menu.focus_lost(Some(false)),
            "first frame, not focused yet"
        );
        assert!(!menu.focus_lost(None));
        assert!(!menu.focus_lost(Some(false)));
        assert!(!menu.focus_lost(Some(true)), "the focus arrived");
        assert!(menu.focus_lost(Some(false)), "a click elsewhere");
    }

    /// The menus inside a window scroll when they are higher than it. This one is a window of
    /// its own that takes the size it says, and would have stayed as low as it opened.
    #[test]
    fn a_long_menu_asks_for_all_the_room_it_needs() {
        let mut menu = QuickTaskMenu::new(&AppConfig::in_memory());
        menu.presets = vec![menu.presets[0].clone(); 40];
        let shown = crate::media::render(0.0, move |ui, height| {
            *height = menu.ui(ui, &crate::media::test_colors()).1.height();
        });
        assert!(*shown.state() > 40.0 * crate::menus::ITEM_HEIGHT);
    }
}
